use std::error::Error;

use serde::Deserialize;
use thermite::http::header::{REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS};
use thermite::http::{HeaderMap, HeaderValue};
use thermite::{
    App, Model, Query, ReferrerPolicy, Response, SecurityHeadersMiddleware, StatusCode, TestClient,
};

use crate::support::{DOCS_STATUS, RunningServer, TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    limit: u32,
}

fn assert_defaults(headers: &HeaderMap, what: &str) {
    assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff", "{what}");
    assert_eq!(headers[X_FRAME_OPTIONS], "DENY", "{what}");
    assert_eq!(headers[REFERRER_POLICY], "no-referrer", "{what}");
}

fn app(middleware: SecurityHeadersMiddleware) -> Result<App, Box<dyn Error>> {
    Ok(App::new()
        .middleware(middleware)
        .get("/items", |Query(paging): Query<Paging>| async move {
            paging.limit.to_string()
        })?
        .post("/upload", || async { "uploaded" })?
        .get("/embed", || async {
            let mut response = Response::new("embed".to_owned().into());
            response
                .headers_mut()
                .insert(X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
            response
        })?)
}

#[tokio::test]
async fn sends_the_default_headers_on_routes_404s_422s_and_the_docs() -> TestResult {
    let server = RunningServer::start(with_docs(app(SecurityHeadersMiddleware::new())?)).await?;

    for (path, status) in [
        ("/items?limit=5", StatusCode::OK),
        ("/items?limit=many", StatusCode::UNPROCESSABLE_ENTITY),
        ("/users", StatusCode::NOT_FOUND),
        ("/openapi.json", DOCS_STATUS),
    ] {
        let response = reqwest::get(server.url(path)).await?;

        assert_eq!(response.status(), status, "{path}");
        assert_defaults(response.headers(), path);
    }
    server.stop().await
}

#[tokio::test]
async fn a_body_the_server_refuses_before_the_app_runs_gets_none() -> TestResult {
    let app = app(SecurityHeadersMiddleware::new())?;
    let server = RunningServer::start_with(app, |server| server.with_body_limit(8)).await?;
    let client = reqwest::Client::new();

    let at_limit = client
        .post(server.url("/upload"))
        .body("x".repeat(8))
        .send()
        .await?;
    let past_limit = client
        .post(server.url("/upload"))
        .body("x".repeat(9))
        .send()
        .await?;

    assert_eq!(at_limit.status(), StatusCode::OK);
    assert_defaults(at_limit.headers(), "at the limit");
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(past_limit.headers().get(X_FRAME_OPTIONS).is_none());
    server.stop().await
}

#[tokio::test]
async fn keeps_a_header_the_route_set_and_leaves_out_one_turned_off() -> TestResult {
    let middleware = SecurityHeadersMiddleware::new()
        .content_type_options(false)
        .referrer_policy(Some(ReferrerPolicy::SameOrigin));
    let client = TestClient::start(app(middleware)?).await?;

    let embed = client.get("/embed").send().await?;

    assert_eq!(embed.headers()[X_FRAME_OPTIONS], "SAMEORIGIN");
    assert_eq!(embed.headers()[REFERRER_POLICY], "same-origin");
    assert!(embed.headers().get(X_CONTENT_TYPE_OPTIONS).is_none());
    client.stop().await;
    Ok(())
}

#[cfg(feature = "docs-ui")]
#[tokio::test]
async fn the_docs_pages_keep_their_own_content_security_policy() -> TestResult {
    use thermite::http::header::CONTENT_SECURITY_POLICY;

    let server = RunningServer::start(with_docs(app(SecurityHeadersMiddleware::new())?)).await?;

    let swagger_ui = reqwest::get(server.url("/docs")).await?;

    assert_eq!(swagger_ui.status(), StatusCode::OK);
    assert_eq!(
        swagger_ui.headers()[CONTENT_SECURITY_POLICY],
        "default-src 'self'; object-src 'none'; base-uri 'none'; img-src 'self' data:; connect-src 'self'"
    );
    assert_defaults(swagger_ui.headers(), "/docs");
    server.stop().await
}
