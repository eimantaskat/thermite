// the promises every implementation of a trait keeps, checked against each provided one
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
#[cfg(feature = "openapi")]
use serde_json::Value;
#[cfg(feature = "openapi")]
use thermite::TestResponse;
#[cfg(feature = "openapi")]
use thermite::http::header::CONTENT_TYPE;
use thermite::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use thermite::{
    App, Cookie, CorsMiddleware, Form, FromRequest, Handler, Header, Html, HttpBasicCredentials,
    HttpError, HttpsRedirectMiddleware, IntoResponse, Json, Middleware, Model, Next,
    OptionalFromRequest, Path, PlainText, Query, Request, Response, ResponseDescription, Schema,
    SecurityScheme, StatusCode, TestClient, TestRequest, TrustedHostMiddleware,
};

use crate::support::{TestResult, with_docs};
use schemes::{Bearer, Code, CookieKey, HeaderKey, OpenId, Password, QueryKey};

const OK: StatusCode = StatusCode::OK;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Token {
    x_token: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Id {
    id: u32,
}

#[derive(SecurityScheme)]
#[security(http_basic)]
struct Basic(HttpBasicCredentials);

// a failure that says which status it answers, so the docs can list it
struct Missing;

impl IntoResponse for Missing {
    fn describe() -> Vec<ResponseDescription> {
        vec![
            ResponseDescription::new(StatusCode::NOT_FOUND, "Item not found")
                .with_schema(Schema::any()),
        ]
    }

    fn into_response(self) -> Response {
        HttpError::new(StatusCode::NOT_FOUND, "Item not found").into_response()
    }
}

fn item() -> Json<Item> {
    Json(Item {
        name: "anvil".to_owned(),
    })
}

// what a route answers, its docs list: the status, and the media type of a body
#[cfg(feature = "openapi")]
fn listed(
    document: &Value,
    method: &str,
    path: &str,
    response: &TestResponse,
) -> Result<(), String> {
    let status = response.status().as_u16().to_string();
    let entry = &document["paths"][path][method]["responses"][&status];
    if entry.is_null() {
        return Err(format!(
            "{method} {path} answered {status}, which its docs do not list"
        ));
    }
    let media_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    match media_type {
        Some(media_type)
            if !response.body().is_empty() && entry["content"][media_type].is_null() =>
        {
            Err(format!(
                "{method} {path} answered {status} as {media_type}, which its docs do not list"
            ))
        }
        _ => Ok(()),
    }
}

// what each request answers is checked in either build, and against the docs with `openapi`
async fn check_listed(
    #[cfg_attr(
        not(feature = "openapi"),
        allow(unused_variables, reason = "only the docs are fetched through it")
    )]
    client: &TestClient,
    answers: Vec<(&str, &str, StatusCode, TestRequest<'_>)>,
) -> Result<(), Box<dyn Error>> {
    #[cfg(feature = "openapi")]
    let document: Value = client.get("/openapi.json").send().await?.json()?;
    let mut unlisted = Vec::new();
    for (method, path, expected, request) in answers {
        let response = request.send().await?;
        if response.status() != expected {
            unlisted.push(format!(
                "{method} {path} answered {}, not {expected}",
                response.status()
            ));
        }
        #[cfg(feature = "openapi")]
        if response.status() == expected
            && let Err(problem) = listed(&document, method, path, &response)
        {
            unlisted.push(problem);
        }
    }
    if unlisted.is_empty() {
        Ok(())
    } else {
        Err(unlisted.join("\n").into())
    }
}

// left out, as the docs list nothing for them: an HttpError, a StatusCode or a (StatusCode, T)
// chooses its status when it is made; a Response is built by hand; a stream, a file or a redirect
// says nothing of its body; and a failure's own success keeps its status whatever the route's is
#[tokio::test]
async fn every_response_type_answers_what_the_docs_list_for_it() -> TestResult {
    let app = App::new()
        .get("/json", || async { item() })?
        .get("/str", || async { "text" })?
        .get("/string", || async { "text".to_owned() })?
        .get("/html", || async { Html("<p>text</p>") })?
        .get("/plain", || async { PlainText("text") })?
        .get("/unit", || async {})?
        .get(
            "/created",
            (|| async { item() }).status(StatusCode::CREATED),
        )?
        .get("/result/{id}", |Path(id): Path<Id>| async move {
            if id.id == 0 { Err(Missing) } else { Ok(item()) }
        })?;
    let client = TestClient::start(with_docs(app)).await?;

    check_listed(
        &client,
        vec![
            ("get", "/json", OK, client.get("/json")),
            ("get", "/str", OK, client.get("/str")),
            ("get", "/string", OK, client.get("/string")),
            ("get", "/html", OK, client.get("/html")),
            ("get", "/plain", OK, client.get("/plain")),
            ("get", "/unit", OK, client.get("/unit")),
            (
                "get",
                "/created",
                StatusCode::CREATED,
                client.get("/created"),
            ),
            ("get", "/result/{id}", OK, client.get("/result/1")),
            (
                "get",
                "/result/{id}",
                StatusCode::NOT_FOUND,
                client.get("/result/0"),
            ),
        ],
    )
    .await?;
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn every_extractor_rejects_with_a_status_the_docs_list() -> TestResult {
    let app = App::new()
        .post("/json", |Json(item): Json<Item>| async move { item.name })?
        .post("/form", |Form(item): Form<Item>| async move { item.name })?
        .get(
            "/query",
            |Query(search): Query<Search>| async move { search.q },
        )?
        .get("/header", |Header(token): Header<Token>| async move {
            token.x_token
        })?
        .get("/cookie", |Cookie(session): Cookie<Session>| async move {
            session.session
        })?
        .get("/path/{id}", |Path(id): Path<Id>| async move {
            id.id.to_string()
        })?
        .get("/basic", |Basic(credentials): Basic| async move {
            credentials.username
        })?;
    let client = TestClient::start(with_docs(app)).await?.with_body_limit(64);

    check_listed(
        &client,
        vec![
            (
                "post",
                "/json",
                INVALID,
                client.post("/json").json(&serde_json::json!({})),
            ),
            (
                "post",
                "/json",
                StatusCode::PAYLOAD_TOO_LARGE,
                client.post("/json").body(vec![b' '; 65]),
            ),
            (
                "post",
                "/json",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                client.post("/json").body("{}"),
            ),
            (
                "post",
                "/form",
                INVALID,
                client.post("/form").form([("other", "x")]),
            ),
            (
                "post",
                "/form",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                client.post("/form").json(&serde_json::json!({})),
            ),
            ("get", "/query", INVALID, client.get("/query")),
            ("get", "/header", INVALID, client.get("/header")),
            ("get", "/cookie", INVALID, client.get("/cookie")),
            ("get", "/path/{id}", INVALID, client.get("/path/x")),
            (
                "get",
                "/basic",
                StatusCode::UNAUTHORIZED,
                client.get("/basic"),
            ),
            (
                "get",
                "/basic",
                StatusCode::UNAUTHORIZED,
                client
                    .get("/basic")
                    .header(AUTHORIZATION, "Basic not-base64"),
            ),
        ],
    )
    .await?;
    client.stop().await;
    Ok(())
}

// a middleware lets a request it has no business with reach the route once, and hands back what the route answered
async fn passes_through(middleware: impl Middleware) -> Result<(), Box<dyn Error>> {
    let reached = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reached);
    let app = App::new()
        .get("/", move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                (StatusCode::ACCEPTED, "reached")
            }
        })?
        .middleware(middleware);
    let client = TestClient::start(app).await?;

    let response = client.get("/").send().await?;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.text()?, "reached");
    assert_eq!(reached.load(Ordering::SeqCst), 1);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn every_provided_middleware_passes_on_a_request_it_lets_through() -> TestResult {
    passes_through(|request: Request, next: Next| next.run(request)).await?;
    passes_through(
        CorsMiddleware::builder()
            .allow_origins(["https://example.com"])
            .build()?,
    )
    .await?;
    #[cfg(feature = "gzip")]
    passes_through(thermite::GZipMiddleware::new()).await?;
    passes_through(HttpsRedirectMiddleware::new(["testserver"])?).await?;
    passes_through(TrustedHostMiddleware::new(["testserver"])?).await?;
    Ok(())
}

// the credentials are what the scheme reads, which these tests check through the response alone
#[allow(dead_code)]
mod schemes {
    use thermite::{HttpAuthorizationCredentials, SecurityScheme};

    #[derive(SecurityScheme)]
    #[security(api_key, query = "key")]
    pub struct QueryKey(pub String);

    #[derive(SecurityScheme)]
    #[security(api_key, header = "x-key")]
    pub struct HeaderKey(pub String);

    #[derive(SecurityScheme)]
    #[security(api_key, cookie = "key")]
    pub struct CookieKey(pub String);

    #[derive(SecurityScheme)]
    #[security(http_bearer)]
    pub struct Bearer(pub HttpAuthorizationCredentials);

    #[derive(SecurityScheme)]
    #[security(oauth2_password, token_url = "token")]
    pub struct Password(pub String);

    #[derive(SecurityScheme)]
    #[security(
        oauth2_authorization_code,
        authorization_url = "authorize",
        token_url = "token"
    )]
    pub struct Code(pub String);

    #[derive(SecurityScheme)]
    #[security(open_id_connect, open_id_connect_url = "https://example.com/openid")]
    pub struct OpenId(pub String);
}

// a scheme answers 401 with a challenge without credentials, the docs list it, and `Option` of it lets the request in
async fn authenticates<Scheme: SecurityScheme + FromRequest + OptionalFromRequest + 'static>(
    target: &str,
    header: Option<(&'static str, &'static str)>,
) -> Result<(), Box<dyn Error>> {
    let app = App::new()
        .get("/required", |_: Scheme| async { "in" })?
        .get("/optional", |scheme: Option<Scheme>| async move {
            if scheme.is_some() { "in" } else { "anonymous" }
        })?;
    let client = TestClient::start(with_docs(app)).await?;

    let refused = client.get("/required").send().await?;
    let admitted = match header {
        Some((name, value)) => client.get(target).header(name, value),
        None => client.get(target),
    }
    .send()
    .await?;
    let anonymous = client.get("/optional").send().await?;

    let name = std::any::type_name::<Scheme>();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED, "{name}");
    assert!(refused.headers().contains_key(WWW_AUTHENTICATE), "{name}");
    assert_eq!(admitted.text()?, "in", "{name}");
    assert_eq!(anonymous.text()?, "anonymous", "{name}");
    #[cfg(feature = "openapi")]
    {
        let document: Value = client.get("/openapi.json").send().await?.json()?;
        listed(&document, "get", "/required", &refused)?;
        let schemes = document["components"]["securitySchemes"]
            .as_object()
            .ok_or("no security schemes")?;
        assert_eq!(schemes.len(), 1, "{name}");
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn every_security_scheme_refuses_a_request_without_credentials_the_same_way() -> TestResult {
    let bearer = Some(("authorization", "Bearer token"));
    authenticates::<QueryKey>("/required?key=secret", None).await?;
    authenticates::<HeaderKey>("/required", Some(("x-key", "secret"))).await?;
    authenticates::<CookieKey>("/required", Some(("cookie", "key=secret"))).await?;
    authenticates::<Basic>("/required", Some(("authorization", "Basic YTpi"))).await?;
    authenticates::<Bearer>("/required", bearer).await?;
    authenticates::<Password>("/required", bearer).await?;
    authenticates::<Code>("/required", bearer).await?;
    authenticates::<OpenId>("/required", bearer).await?;
    Ok(())
}
