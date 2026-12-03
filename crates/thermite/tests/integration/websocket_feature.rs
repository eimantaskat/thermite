use thermite::http::header::{
    CONNECTION, CONTENT_TYPE, HOST, LOCATION, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use thermite::{
    App, HttpsRedirectMiddleware, Next, Request, StatusCode, TestClient, TestRequest, TestResponse,
    TrustedHostMiddleware,
};

use crate::support::TestResult;

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn app() -> Result<App, thermite::RouteError> {
    App::new().get("/items", || async { "items" })
}

// the handshake TestClient::websocket sends, written by hand so it is the same request in either build
fn handshake<'client>(client: &'client TestClient, path: &str) -> TestRequest<'client> {
    client
        .get(path)
        .header(CONNECTION, "upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, KEY)
        .follow_redirects(false)
}

fn assert_refused_with_403(response: &TestResponse) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert!(response.body().is_empty());
}

#[tokio::test]
async fn a_handshake_no_websocket_route_takes_answers_403_in_either_build() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let to_an_http_route = handshake(&client, "/items").send().await?;
    let to_no_route = handshake(&client, "/missing").send().await?;
    let plain = client.get("/items").send().await?;

    assert_refused_with_403(&to_an_http_route);
    assert_refused_with_403(&to_no_route);
    assert_eq!(plain.text()?, "items");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_handshake_it_cannot_read_answers_as_rfc_6455_says_in_either_build() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let old_version = handshake(&client, "/items")
        .header(SEC_WEBSOCKET_VERSION, "8")
        .send()
        .await?;
    let short_key = handshake(&client, "/items")
        .header(SEC_WEBSOCKET_KEY, "c2hvcnQ=")
        .send()
        .await?;

    assert_eq!(old_version.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(old_version.headers()[SEC_WEBSOCKET_VERSION], "13");
    assert_eq!(short_key.status(), StatusCode::BAD_REQUEST);
    assert!(short_key.body().is_empty());
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn middleware_sees_a_handshake_as_with_the_feature() -> TestResult {
    let answering = app()?.middleware(|_: Request, _: Next| async {
        thermite::Response::new("answered by the middleware".into())
    });
    let trusted = app()?.middleware(TrustedHostMiddleware::new(["example.com"])?);
    let redirecting = app()?.middleware(HttpsRedirectMiddleware::new(["testserver"])?);
    let answering = TestClient::start(answering).await?;
    let trusted = TestClient::start(trusted).await?;
    let redirecting = TestClient::start(redirecting)
        .await?
        .with_base_url("http://testserver");

    let skipped = handshake(&answering, "/items").send().await?;
    let wrong_host = handshake(&trusted, "/items")
        .header(HOST, "evil.com")
        .send()
        .await?;
    let redirected = handshake(&redirecting, "/items").send().await?;

    assert_refused_with_403(&skipped);
    assert_eq!(wrong_host.status(), StatusCode::BAD_REQUEST);
    assert_eq!(wrong_host.text()?, "Invalid host header");
    assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(redirected.headers()[LOCATION], "wss://testserver/items");
    answering.stop().await;
    trusted.stop().await;
    redirecting.stop().await;
    Ok(())
}
