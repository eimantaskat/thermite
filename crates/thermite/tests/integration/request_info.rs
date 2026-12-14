use std::convert::Infallible;
use std::future::{Future, ready};

use http::header::HOST;
use serde::Deserialize;
use thermite::{
    App, Arguments, Dependency, Depends, Error, Extension, FromRequest, HttpError, Method, Model,
    Next, Path, Request, RequestInfo, RequestValidationError, Requirements, Response, Route,
    Router, StatusCode, TestClient, UrlForError, Value, exception_handlers, get, routes,
};
#[cfg(feature = "websocket")]
use thermite::{WebSocket, WebSocketDisconnect};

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

// builds a route's path from a `RequestInfo` it makes itself, forwarding its needs or not
struct OwnPath<const FORWARDS: bool>(Result<String, UrlForError>);

impl<const FORWARDS: bool> FromRequest for OwnPath<FORWARDS> {
    type Rejection = Infallible;

    fn require(requirements: &mut Requirements) {
        if FORWARDS {
            <RequestInfo as FromRequest>::require(requirements);
        }
    }

    async fn from_request(request: &Request, arguments: &Arguments) -> Result<Self, Infallible> {
        let Ok(info) = RequestInfo::from_request(request, arguments).await;
        Ok(Self(info.url_path_for::<&str>("own", [])))
    }
}

async fn forwards(OwnPath(path): OwnPath<true>) -> Result<String, Error> {
    Ok(path?)
}

async fn forgets(OwnPath(path): OwnPath<false>) -> String {
    match path {
        Ok(path) => path,
        Err(error) => error.to_string(),
    }
}

#[tokio::test]
async fn an_extractor_forwarding_request_info_s_needs_builds_urls() -> TestResult {
    let app = App::new().routes([Route::new(Method::GET, "/own", forwards).name("own")])?;
    let client = TestClient::start(app).await?;

    let response = client.get("/own").send().await?;

    assert_eq!(response.text()?, "/own");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_extractor_forgetting_request_info_s_needs_is_told_what_to_forward() -> TestResult {
    let app = App::new().routes([Route::new(Method::GET, "/own", forgets).name("own")])?;
    let client = TestClient::start(app).await?;

    let response = client.get("/own").send().await?;

    assert_eq!(
        response.text()?,
        "no URL can be built for `own`, since the request carries no route table: either it did \
         not come through a started app, or an extractor that makes a `RequestInfo` in its own \
         `from_request` does not call `RequestInfo::require` from its `require`"
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_forgetful_extractor_fails_whatever_the_other_routes_read() -> TestResult {
    let app = App::new()
        .routes([
            Route::new(Method::GET, "/own", forgets).name("own"),
            Route::new(Method::GET, "/forwards", forwards),
        ])?
        .exception_handler(|_: &RequestInfo, error: &HttpError| (error.status(), "handled"));
    let client = TestClient::start(app).await?;

    let forgotten = client.get("/own").send().await?;
    let forwarded = client.get("/forwards").send().await?;

    assert!(
        forgotten
            .text()?
            .starts_with("no URL can be built for `own`"),
        "{}",
        forgotten.text()?
    );
    assert_eq!(forwarded.text()?, "/own");
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
async fn sends_own_path(
    socket: WebSocket,
    request: RequestInfo,
) -> Result<(), WebSocketDisconnect> {
    let path = request
        .url_path_for::<&str>("own", [])
        .unwrap_or_else(|error| error.to_string());
    let mut connection = socket.accept().await?;
    connection.send_text(path).await?;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handler_taking_request_info_gets_the_route_table() -> TestResult {
    let app = App::new().routes([Route::websocket("/own", sends_own_path).name("own")])?;
    let client = TestClient::start(app).await?;

    let mut socket = client.websocket("/own").connect().await?;
    let path = socket.receive_text().await?;

    assert_eq!(path, "/own");
    client.stop().await;
    Ok(())
}

// fails the route unless its request carries the table
#[derive(Clone)]
struct BuildsUrls;

impl Dependency for BuildsUrls {
    type Needs = RequestInfo;
    type Rejection = Error;

    fn resolve(request: RequestInfo) -> impl Future<Output = Result<Self, Error>> + Send {
        ready(
            request
                .url_path_for::<&str>("own", [])
                .map(|_| Self)
                .map_err(Error::from),
        )
    }
}

async fn reads_nothing() -> &'static str {
    "read"
}

#[tokio::test]
async fn an_app_dependency_needing_request_info_gets_the_route_table() -> TestResult {
    let app = App::new().dependency::<BuildsUrls>().routes([Route::new(
        Method::GET,
        "/own",
        reads_nothing,
    )
    .name("own")])?;
    let client = TestClient::start(app).await?;

    let response = client.get("/own").send().await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text()?, "read");
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct OwnUrl(String);

impl Dependency for OwnUrl {
    type Needs = RequestInfo;
    type Rejection = Error;

    fn resolve(request: RequestInfo) -> impl Future<Output = Result<Self, Error>> + Send {
        ready(
            request
                .url_path_for::<&str>("own", [])
                .map(Self)
                .map_err(Error::from),
        )
    }
}

async fn through_a_dependency(Depends(OwnUrl(path)): Depends<OwnUrl>) -> String {
    path
}

async fn plain_failure() -> Result<&'static str, HttpError> {
    Err(HttpError::new(StatusCode::NOT_FOUND, "gone"))
}

#[tokio::test]
async fn the_route_table_reaches_dependencies_and_exception_handlers() -> TestResult {
    let through =
        App::new().routes([Route::new(Method::GET, "/own", through_a_dependency).name("own")])?;
    let handled = App::new()
        .routes([Route::new(Method::GET, "/own", plain_failure).name("own")])?
        .exception_handler(|request: &RequestInfo, _: &HttpError| {
            request
                .url_path_for::<&str>("own", [])
                .unwrap_or_else(|error| error.to_string())
        });
    let through = TestClient::start(through).await?;
    let handled = TestClient::start(handled).await?;

    let from_dependency = through.get("/own").send().await?;
    let from_handler = handled.get("/own").send().await?;

    assert_eq!(from_dependency.text()?, "/own");
    assert_eq!(from_handler.text()?, "/own");
    through.stop().await;
    handled.stop().await;
    Ok(())
}
