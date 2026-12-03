use http::header::HOST;
use serde::Deserialize;
#[cfg(feature = "websocket")]
use thermite::WebSocket;
use thermite::{
    App, Error, Extension, HttpError, Model, Next, Path, Request, RequestInfo,
    RequestValidationError, Response, Router, StatusCode, TestClient, UrlForError, Value,
    exception_handlers, get, routes,
};

use crate::support::{RunningServer, TestResult};

#[derive(Debug, Clone, PartialEq, Eq)]
struct User(String);

fn puts_the_user(app: App) -> App {
    app.middleware(|mut request: Request, next: Next| async move {
        request.extensions_mut().insert(User("alice".to_owned()));
        next.run(request).await
    })
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

async fn describe_request(request: RequestInfo) -> String {
    format!(
        "{} {} from {} at {}, user {:?}, agent {:?}",
        request.method(),
        request.uri(),
        request
            .client()
            .map(|client| client.to_string())
            .unwrap_or_default(),
        request.base_url(),
        request.extension::<User>(),
        request.headers().get("user-agent"),
    )
}

#[tokio::test]
async fn a_test_client_reports_the_loopback_address_and_its_host() -> TestResult {
    let client =
        TestClient::start(puts_the_user(App::new()).get("/who", describe_request)?).await?;

    let response = client
        .get("/who?x=1")
        .header("user-agent", "tests")
        .send()
        .await?;

    assert_eq!(
        response.text()?,
        r#"GET /who?x=1 from 127.0.0.1:50000 at https://testserver/, user Some(User("alice")), agent Some("tests")"#
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_server_reports_the_peer_of_the_connection() -> TestResult {
    let server = RunningServer::start(App::new().get("/who", describe_request)?).await?;
    let url = server.url("/who");
    let host = url
        .trim_start_matches("http://")
        .trim_end_matches("/who")
        .to_owned();

    let text = reqwest::get(&url).await?.text().await?;

    let peer = text
        .split(" from ")
        .nth(1)
        .and_then(|rest| rest.split(" at ").next())
        .unwrap_or_default()
        .to_owned();
    assert!(peer.starts_with("127.0.0.1:"), "{text}");
    assert_ne!(peer, format!("127.0.0.1:{}", 50000));
    assert!(text.contains(&format!(" at http://{host}/,")), "{text}");
    server.stop().await
}

#[get("/me")]
async fn read_me(Extension(User(name)): Extension<User>) -> String {
    name
}

#[tokio::test]
async fn an_extension_reads_what_a_middleware_stored() -> TestResult {
    let client = TestClient::start(puts_the_user(App::new()).routes(routes![read_me])?).await?;
    let without = TestClient::start(App::new().routes(routes![read_me])?).await?;

    let found = client.get("/me").send().await?;
    let missing = without.get("/me").send().await?;

    assert_eq!(found.text()?, "alice");
    assert_eq!(missing.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(missing.text()?, "Internal Server Error");
    client.stop().await;
    without.stop().await;
    Ok(())
}

#[get("/items/{item_id}")]
async fn read_item(Path(item): Path<ItemPath>, request: RequestInfo) -> Result<String, Error> {
    let url = request.url_for("read_item", [("item_id", format!("{} b", item.item_id))])?;
    let path = request.url_path_for("read_item", [("item_id", 7)])?;
    let user = request.url_path_for("read_user", [("user_id", "u")])?;
    #[cfg(feature = "websocket")]
    let socket = format!(" {}", request.url_path_for::<&str>("echo", [])?);
    #[cfg(not(feature = "websocket"))]
    let socket = String::new();
    Ok(format!("{url} {path} {user}{socket}"))
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct UserPath {
    user_id: String,
}

#[get("/{user_id}")]
async fn read_user(Path(user): Path<UserPath>) -> String {
    user.user_id
}

#[get("/missing")]
async fn missing(request: RequestInfo) -> Result<String, Error> {
    Ok(request.url_for("nothing", [("a", 1)])?)
}

#[cfg(feature = "websocket")]
async fn echo(_: WebSocket) {}

fn url_app() -> Result<App, thermite::RouteError> {
    let app = App::new()
        .routes(routes![read_item, missing])?
        .include_router(Router::new().prefix("/users").routes(routes![read_user]))?;
    #[cfg(feature = "websocket")]
    let app = app.websocket("/echo", echo)?;
    Ok(app)
}

#[tokio::test]
async fn url_for_builds_the_url_of_a_named_route() -> TestResult {
    let client = TestClient::start(url_app()?).await?;

    let local = client.get("/items/a").send().await?;
    let elsewhere = client
        .get("/items/a")
        .header(HOST, "example.com:8080")
        .send()
        .await?;

    let socket = if cfg!(feature = "websocket") {
        " /echo"
    } else {
        ""
    };
    assert_eq!(
        local.text()?,
        format!("https://testserver/items/a%20b /items/7 /users/u{socket}")
    );
    assert!(
        elsewhere
            .text()?
            .starts_with("https://example.com:8080/items/a%20b ")
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_unknown_route_name_answers_500_with_the_error() -> TestResult {
    let app = url_app()?.exception_handler(|_: &RequestInfo, error: &UrlForError| {
        (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    });
    let client = TestClient::start(app).await?;
    let plain = TestClient::start(url_app()?).await?;

    let handled = client.get("/missing").send().await?;
    let unhandled = plain.get("/missing").send().await?;

    assert_eq!(
        handled.text()?,
        "no route is named `nothing` with the parameters `a`"
    );
    assert_eq!(unhandled.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    plain.stop().await;
    Ok(())
}

#[get("/fails")]
async fn fails() -> Result<&'static str, HttpError> {
    Err(HttpError::new(StatusCode::NOT_FOUND, "gone"))
}

#[tokio::test]
async fn an_exception_handler_gets_the_request() -> TestResult {
    let app = puts_the_user(App::new())
        .exception_handler(|request: &RequestInfo, error: &HttpError| {
            let user = request.extension::<User>().map(|User(name)| name.clone());
            let url = request
                .url_path_for::<&str>("fails", [])
                .unwrap_or_default();
            (
                error.status(),
                format!(
                    "{} {} by {} at {url}",
                    request.method(),
                    request.uri().path(),
                    user.unwrap_or_default()
                ),
            )
        })
        .routes(routes![fails])?;
    let client = TestClient::start(app).await?;

    let failed = client.get("/fails").send().await?;
    let unknown = client.get("/nowhere").send().await?;

    assert_eq!(failed.status(), StatusCode::NOT_FOUND);
    assert_eq!(failed.text()?, "GET /fails by alice at /fails");
    assert_eq!(unknown.text()?, "GET /nowhere by alice at /fails");
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Limit {
    limit: i64,
}

#[get("/items")]
async fn read_items(thermite::Query(Limit { limit }): thermite::Query<Limit>) -> String {
    limit.to_string()
}

fn logs_then_answers(request: &RequestInfo, error: &HttpError) -> Response {
    tracing::warn!(path = request.uri().path(), %error, "failed");
    exception_handlers::http_error(request, error)
}

#[tokio::test]
async fn the_default_handlers_answer_as_the_app_does_without_any() -> TestResult {
    let reusing = App::new()
        .exception_handler(logs_then_answers)
        .exception_handler(exception_handlers::request_validation_error)
        .routes(routes![fails, read_items])?;
    let client = TestClient::start(reusing).await?;
    let plain = TestClient::start(App::new().routes(routes![fails, read_items])?).await?;

    for path in ["/fails", "/items?limit=x", "/nowhere"] {
        let reused = client.get(path).send().await?;
        let default = plain.get(path).send().await?;

        assert_eq!(reused.status(), default.status(), "{path}");
        assert_eq!(reused.headers(), default.headers(), "{path}");
        assert_eq!(reused.json::<Value>()?, default.json::<Value>()?, "{path}");
    }
    client.stop().await;
    plain.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_validation_handler_can_build_on_the_default() -> TestResult {
    let app = App::new()
        .exception_handler(|request: &RequestInfo, error: &RequestValidationError| {
            let mut response = exception_handlers::request_validation_error(request, error);
            *response.status_mut() = StatusCode::BAD_REQUEST;
            response
        })
        .routes(routes![read_items])?;
    let client = TestClient::start(app).await?;

    let response = client.get("/items?limit=x").send().await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<Value>()?["detail"][0]["loc"],
        serde_json::json!(["query", "limit"])
    );
    client.stop().await;
    Ok(())
}
