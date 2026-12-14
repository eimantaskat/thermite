use serde::Deserialize;
use thermite::{
    App, Error, Method, Model, Path, RequestInfo, Route, RouteError, Router, StatusCode,
    TestClient, UrlForError, get, routes,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[get("/items/{item_id}", name = "item")]
async fn read_item(Path(path): Path<ItemPath>) -> String {
    path.item_id
}

async fn links(request: RequestInfo) -> Result<String, Error> {
    Ok(format!(
        "{} {} {}",
        request.url_path_for::<&str>("home", [])?,
        request.url_path_for("item", [("item_id", 7)])?,
        request.url_for::<&str>("home", [])?,
    ))
}

#[tokio::test]
async fn a_closure_route_named_by_hand_has_a_url() -> TestResult {
    let app = App::new()
        .routes([
            Route::new(Method::GET, "/", || async { "home" }).name("home"),
            Route::new(Method::GET, "/links", links),
        ])?
        .routes(routes![read_item])?;
    let client = TestClient::start(app).await?;

    let answer = client.get("/links").send().await?;
    client.stop().await;

    assert_eq!(answer.text()?, "/ /items/7 https://testserver/");
    Ok(())
}

#[tokio::test]
async fn a_name_given_by_hand_replaces_the_handler_name() -> TestResult {
    let app = App::new().routes(routes![read_item])?.get(
        "/check",
        |request: RequestInfo| async move {
            let by_function = request.url_path_for("read_item", [("item_id", 1)]);
            format!("{by_function:?}")
        },
    )?;
    let client = TestClient::start(app).await?;

    let answer = client.get("/check").send().await?;
    client.stop().await;

    assert!(
        answer.text()?.starts_with("Err(NoRoute"),
        "{}",
        answer.text()?
    );
    Ok(())
}

#[tokio::test]
async fn routes_at_the_same_path_share_a_name_given_by_hand() -> TestResult {
    let app = App::new().routes([
        Route::new(Method::GET, "/items", || async { "read" }).name("items"),
        Route::new(Method::POST, "/items", || async { "create" }).name("items"),
        Route::new(Method::GET, "/link", |request: RequestInfo| async move {
            request
                .url_path_for::<&str>("items", [])
                .unwrap_or_default()
        }),
    ])?;
    let client = TestClient::start(app).await?;

    let created = client.post("/items").send().await?;
    let link = client.get("/link").send().await?;
    client.stop().await;

    assert_eq!(created.text()?, "create");
    assert_eq!(link.text()?, "/items");
    Ok(())
}

async fn item_of(Path(path): Path<ItemPath>) -> String {
    path.item_id
}

#[test]
fn refuses_a_name_given_by_hand_to_routes_at_different_paths() {
    let twice = App::new().routes([
        Route::new(Method::GET, "/a/{item_id}", item_of).name("item"),
        Route::new(Method::GET, "/b/{item_id}", item_of).name("item"),
    ]);
    let after_a_function = App::new()
        .routes([Route::new(Method::GET, "/other", || async {}).name("read_items")])
        .and_then(|app| app.routes(routes![v1::read_items]));
    let other_parameters = App::new().routes([
        Route::new(Method::GET, "/a", || async {}).name("item"),
        Route::new(Method::GET, "/b/{item_id}", item_of).name("item"),
    ]);

    assert_eq!(
        twice.err(),
        Some(RouteError::DuplicateRouteName {
            name: "item".to_owned(),
            path: "/b/{item_id}".to_owned(),
            other: "/a/{item_id}".to_owned()
        })
    );
    assert!(
        matches!(after_a_function, Err(RouteError::DuplicateRouteName { .. })),
        "{after_a_function:?}"
    );
    assert!(other_parameters.is_ok());
}

fn items(name: &str) -> Router {
    Router::new().routes([Route::new(Method::GET, "/items", || async {}).name(name)])
}

#[test]
fn a_router_with_a_named_route_is_included_once_per_name() {
    let twice = App::new()
        .include_router(items("items").prefix("/v1"))
        .and_then(|app| app.include_router(items("items").prefix("/v2")));
    let named_per_prefix = App::new()
        .include_router(items("v1_items").prefix("/v1"))
        .and_then(|app| app.include_router(items("v2_items").prefix("/v2")));

    assert_eq!(
        twice.err(),
        Some(RouteError::DuplicateRouteName {
            name: "items".to_owned(),
            path: "/v2/items".to_owned(),
            other: "/v1/items".to_owned()
        })
    );
    assert!(named_per_prefix.is_ok());
}

#[test]
fn refuses_an_empty_name() {
    let empty = App::new().routes([Route::new(Method::GET, "/", || async {}).name("")]);

    assert_eq!(
        empty.err(),
        Some(RouteError::EmptyRouteName {
            path: "/".to_owned()
        })
    );
}

mod v1 {
    use thermite::get;

    #[get("/items")]
    pub async fn read_items() {}
}

mod v2 {
    use thermite::get;

    #[get("/items")]
    pub async fn read_items() {}
}

#[tokio::test]
async fn a_handler_name_routes_at_different_paths_share_is_ambiguous() -> TestResult {
    let app = App::new()
        .include_router(Router::new().prefix("/v1").routes(routes![v1::read_items]))?
        .include_router(Router::new().prefix("/v2").routes(routes![v2::read_items]))?
        .get("/link", |request: RequestInfo| async move {
            Ok::<_, Error>(request.url_path_for::<&str>("read_items", [])?)
        })?
        .exception_handler(|_: &RequestInfo, error: &UrlForError| {
            (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
        });
    let client = TestClient::start(app).await?;

    let link = client.get("/link").send().await?;
    client.stop().await;

    assert_eq!(link.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        link.text()?,
        "routes at different paths are named `read_items` with the parameters (none), so a name given by hand has to tell them apart"
    );
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_route_named_by_hand_has_a_ws_url() -> TestResult {
    use thermite::{WebSocket, websocket};

    #[websocket("/chat", name = "chat")]
    async fn chat(_: WebSocket) {}

    let app =
        App::new()
            .routes(routes![chat])?
            .get("/link", |request: RequestInfo| async move {
                Ok::<_, thermite::Error>(request.url_for::<&str>("chat", [])?)
            })?;
    let client = TestClient::start(app).await?;

    let link = client.get("/link").send().await?;
    client.stop().await;

    assert_eq!(link.text()?, "wss://testserver/chat");
    Ok(())
}
