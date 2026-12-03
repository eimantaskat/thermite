use serde::Deserialize;
use thermite::{
    App, Field, HttpError, Json, Model, Path, RequestInfo, RequestValidationError, RouteError,
    Router, StatusCode, TestClient, TestResponse, get, routes,
};
#[cfg(feature = "openapi")]
use thermite::{Method, OpenApiError, ServerError};

use crate::support::{TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
}

// another model of the same name, as two modules can each have their own `Item`
#[derive(Deserialize)]
#[allow(dead_code, reason = "only whether the app starts matters")]
struct OtherItem {}

impl Model for OtherItem {
    fn fields() -> Vec<Field> {
        Vec::new()
    }

    fn name() -> String {
        "Item".to_owned()
    }
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: i64,
}

// the doc comment is the route's description in the docs
/// Reads an item.
#[get(
    "/items/{item_id}",
    summary = "Read an item",
    tags("items"),
    operation_id = "read",
    response_description = "The item",
    include_in_schema = false,
    responses(404 = "Item not found")
)]
#[deprecated]
async fn read_item(Path(path): Path<ItemPath>) -> Result<String, HttpError> {
    match path.item_id {
        1 => Ok("hot".to_owned()),
        _ => Err(HttpError::new(StatusCode::NOT_FOUND, "Item not found")),
    }
}

#[cfg(not(feature = "openapi"))]
async fn status(client: &TestClient, path: &str) -> Result<StatusCode, Box<dyn std::error::Error>> {
    Ok(client.get(path).send().await?.status())
}

#[cfg(not(feature = "openapi"))]
#[tokio::test]
async fn serves_no_document_or_docs_page_without_the_openapi_feature() -> TestResult {
    let client = TestClient::start(App::new().get("/items", || async { "items" })?).await?;

    for path in ["/openapi.json", "/docs", "/redoc"] {
        assert_eq!(
            status(&client, path).await?,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(status(&client, "/items").await?, StatusCode::OK);
    client.stop().await;
    Ok(())
}

#[allow(deprecated, reason = "the route is marked deprecated in the docs only")]
#[tokio::test]
async fn route_metadata_changes_nothing_a_route_answers() -> TestResult {
    let router = Router::new().tag("store").routes(routes![read_item]);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let found = client.get("/items/1").send().await?;
    let missing = client.get("/items/2").send().await?;

    assert_eq!(found.text()?, "hot");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_validation_error_handler_answers_in_either_build() -> TestResult {
    let app = App::new()
        .exception_handler(|_: &RequestInfo, _: &RequestValidationError| {
            (StatusCode::BAD_REQUEST, "invalid")
        })
        .post("/items", |Json(item): Json<Item>| async move { item.name })?;
    let client = TestClient::start(app).await?;

    let response: TestResponse = client.post("/items").json(&"not an item").send().await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.text()?, "invalid");
    client.stop().await;
    Ok(())
}

// with the feature and the docs on, the document's own checks run when the app starts, so an app may stop starting
#[tokio::test]
async fn a_route_on_a_docs_path_starts_only_while_no_docs_are_served() -> TestResult {
    let app = || App::new().get("/openapi.json", || async { "mine" });

    let off = TestClient::start(app()?).await?;
    let outcome = TestClient::start(with_docs(app()?)).await;

    assert_eq!(off.get("/openapi.json").send().await?.text()?, "mine");
    off.stop().await;
    #[cfg(not(feature = "openapi"))]
    {
        let client = outcome?;
        assert_eq!(client.get("/openapi.json").send().await?.text()?, "mine");
        client.stop().await;
    }
    #[cfg(feature = "openapi")]
    {
        let Some(ServerError::Startup(error)) = outcome.err() else {
            return Err("the app started".into());
        };
        assert_eq!(
            error.downcast_ref::<OpenApiError>(),
            Some(&OpenApiError::ShadowedRoute {
                method: Method::GET,
                path: "/openapi.json".to_owned()
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn two_models_of_one_name_start_only_while_no_document_is_served() -> TestResult {
    let app = || -> Result<App, RouteError> {
        App::new()
            .post("/items", |Json(item): Json<Item>| async move { item.name })?
            .post("/other", |_: Json<OtherItem>| async {})
    };

    let off = TestClient::start(app()?).await?;
    let outcome = TestClient::start(with_docs(app()?)).await;
    off.stop().await;

    #[cfg(not(feature = "openapi"))]
    {
        let client = outcome?;
        let created = client
            .post("/items")
            .json(&serde_json::json!({"name": "a"}))
            .send()
            .await?;
        let other = client
            .post("/other")
            .json(&serde_json::json!({}))
            .send()
            .await?;
        assert_eq!(created.text()?, "a");
        assert_eq!(other.status(), StatusCode::OK);
        client.stop().await;
    }
    #[cfg(feature = "openapi")]
    {
        let Some(ServerError::Startup(error)) = outcome.err() else {
            return Err("the app started".into());
        };
        assert_eq!(
            error.downcast_ref::<OpenApiError>(),
            Some(&OpenApiError::NameConflict {
                name: "Item".to_owned(),
                method: Method::POST,
                path: "/other".to_owned()
            })
        );
    }
    Ok(())
}
