use serde::{Deserialize, Serialize};
#[cfg(feature = "openapi")]
use serde_json::Value;
use serde_json::json;
use thermite::{
    App, HttpError, Json, Method, Model, Path, RouteError, Router, StatusCode, TestClient, delete,
    get, head, options, patch, post, put, routes, trace,
};

use crate::support::{TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: i64,
}

#[get("/items/{item_id}")]
async fn read_item(Path(path): Path<ItemPath>) -> String {
    format!("item {}", path.item_id)
}

#[get("/")]
async fn answer_get() -> &'static str {
    "GET"
}

#[post("/")]
async fn answer_post() -> &'static str {
    "POST"
}

#[put("/")]
async fn answer_put() -> &'static str {
    "PUT"
}

#[patch("/")]
async fn answer_patch() -> &'static str {
    "PATCH"
}

#[delete("/")]
async fn answer_delete() -> &'static str {
    "DELETE"
}

#[head("/")]
async fn answer_head() -> &'static str {
    "HEAD"
}

#[options("/")]
async fn answer_options() -> &'static str {
    "OPTIONS"
}

#[trace("/")]
async fn answer_trace() -> &'static str {
    "TRACE"
}

// compiled out together with its route, which no `routes!` could name
#[get("/hidden")]
#[cfg(any())]
async fn hidden() {}

#[get("/old")]
#[deprecated = "use /items/{item_id}"]
async fn old_items() -> &'static str {
    "old"
}

mod admin {
    use thermite::post;

    #[post("/reset")]
    pub async fn reset() -> &'static str {
        "reset"
    }
}

#[tokio::test]
async fn each_attribute_routes_its_method_to_its_path() -> TestResult {
    let app = App::new().routes(routes![
        answer_get,
        answer_post,
        answer_put,
        answer_patch,
        answer_delete,
        answer_head,
        answer_options,
        answer_trace,
    ])?;
    let client = TestClient::start(app).await?;

    let mut answered = Vec::new();
    for method in [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
        Method::TRACE,
    ] {
        answered.push(client.request(method, "/").send().await?.text()?.to_owned());
    }
    let head = client.head("/").send().await?;
    client.stop().await;

    assert_eq!(
        answered,
        ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE"]
    );
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-length"], "4");
    Ok(())
}

#[tokio::test]
async fn reads_the_path_parameters_of_its_path() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![read_item])?).await?;

    let response = client.get("/items/7").send().await?;
    let invalid = client.get("/items/seven").send().await?;
    client.stop().await;

    assert_eq!(response.text()?, "item 7");
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[tokio::test]
async fn the_function_can_still_be_called_directly() {
    let answer = read_item(Path(ItemPath { item_id: 3 })).await;

    assert_eq!(answer, "item 3");
}

#[tokio::test]
async fn a_router_nests_the_routes_under_its_prefix_and_tags() -> TestResult {
    let items = Router::new()
        .prefix("/v1")
        .tag("items")
        .routes(routes![read_item, admin::reset]);
    let client = TestClient::start(with_docs(App::new().include_router(items)?)).await?;

    let item = client.get("/v1/items/7").send().await?;
    let reset = client.post("/v1/reset").send().await?;
    #[cfg(feature = "openapi")]
    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    assert_eq!(item.text()?, "item 7");
    assert_eq!(reset.text()?, "reset");
    #[cfg(feature = "openapi")]
    {
        let operation = &document["paths"]["/v1/items/{item_id}"]["get"];
        assert_eq!(operation["summary"], "Read Item");
        assert_eq!(operation["operationId"], "read_item_v1_items__item_id__get");
        assert_eq!(operation["tags"], serde_json::json!(["items"]));
    }
    Ok(())
}

// a deprecated handler is still served, and listing it is its only use
#[tokio::test]
async fn serves_a_deprecated_handler_without_a_warning_from_its_route() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![old_items])?).await?;

    let response = client.get("/old").send().await?;
    client.stop().await;

    assert_eq!(response.text()?, "old");
    Ok(())
}

#[tokio::test]
async fn sits_beside_routes_added_by_method() -> TestResult {
    let app = App::new()
        .get("/", || async { "home" })?
        .routes(routes![read_item])?
        .routes(routes![])?;
    let client = TestClient::start(app).await?;

    let home = client.get("/").send().await?;
    let item = client.get("/items/1").send().await?;
    client.stop().await;

    assert_eq!([home.text()?, item.text()?], ["home", "item 1"]);
    Ok(())
}

mod relative {
    use thermite::get;

    #[get("items")]
    pub async fn items() {}
}

#[test]
fn reports_a_path_the_core_rejects_when_the_routes_are_added() {
    let added = App::new().routes(routes![relative::items]);
    let conflict = App::new().routes(routes![answer_get, answer_get]);

    assert!(matches!(
        added,
        Err(RouteError::MissingLeadingSlash { path }) if path == "items"
    ));
    assert!(matches!(conflict, Err(RouteError::Conflict { .. })));
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
}

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Conflict {
    detail: String,
}

#[post("/items", status = 201)]
async fn create_item(Json(item): Json<Item>) -> Result<Json<Item>, HttpError> {
    if item.name == "taken" {
        return Err(HttpError::new(StatusCode::CONFLICT, "Taken"));
    }
    Ok(Json(item))
}

#[delete(
    "/items/{item_id}",
    status = StatusCode::NO_CONTENT,
    responses(
        404 = "Item not found",
        StatusCode::CONFLICT = ("Item in use", Conflict),
    ),
)]
async fn delete_item(Path(path): Path<ItemPath>) -> Result<(), HttpError> {
    match path.item_id {
        1 => Ok(()),
        _ => Err(HttpError::new(StatusCode::NOT_FOUND, "Item not found")),
    }
}

#[cfg(feature = "openapi")]
#[get("/items", responses(200 = ("Every item", Item)))]
async fn list_items() -> Json<Vec<String>> {
    Json(Vec::new())
}

#[tokio::test]
async fn answers_returned_data_with_the_status_the_attribute_gives() -> TestResult {
    let app = App::new().routes(routes![create_item, delete_item])?;
    let client = TestClient::start(app).await?;

    let created = client
        .post("/items")
        .json(&json!({"name": "hammer"}))
        .send()
        .await?;
    let taken = client
        .post("/items")
        .json(&json!({"name": "taken"}))
        .send()
        .await?;
    let deleted = client.delete("/items/1").send().await?;
    let missing = client.delete("/items/2").send().await?;
    client.stop().await;

    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(created.text()?, r#"{"name":"hammer"}"#);
    assert_eq!(taken.status(), StatusCode::CONFLICT);
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_the_status_and_responses_the_attribute_lists() -> TestResult {
    let app = App::new().routes(routes![create_item, delete_item, list_items])?;
    let client = TestClient::start(with_docs(app)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    let responses = |path: &str, method: &str| document["paths"][path][method]["responses"].clone();
    let statuses = |responses: &Value| -> Vec<String> {
        responses
            .as_object()
            .into_iter()
            .flat_map(|map| map.keys().cloned())
            .collect()
    };
    let created = responses("/items", "post");
    let deleted = responses("/items/{item_id}", "delete");
    let listed = responses("/items", "get");
    assert_eq!(statuses(&created), ["201", "413", "415", "422"]);
    assert_eq!(
        created["201"]["content"]["application/json"]["schema"],
        json!({"$ref": "#/components/schemas/Item"})
    );
    assert_eq!(statuses(&deleted), ["204", "404", "409", "422"]);
    assert_eq!(
        deleted["204"],
        json!({"description": "Successful Response"})
    );
    assert_eq!(deleted["404"], json!({"description": "Item not found"}));
    assert_eq!(
        deleted["409"],
        json!({
            "description": "Item in use",
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Conflict"}}}
        })
    );
    // a 200 listed by `responses` is merged with the output's, as any two at one status are
    assert_eq!(
        listed,
        json!({
            "200": {
                "description": "Successful Response or Every item",
                "content": {"application/json": {"schema": {"anyOf": [
                    {"type": "array", "items": {"type": "string"}},
                    {"$ref": "#/components/schemas/Item"}
                ]}}}
            }
        })
    );
    Ok(())
}

// FastAPI refuses a response model on a 204 route too
#[post("/items/echo", status = 204)]
async fn echo_item(Json(item): Json<Item>) -> Json<Item> {
    Json(item)
}

#[test]
fn refuses_a_returned_body_at_a_status_sent_without_one() {
    let added = App::new().routes(routes![echo_item]);

    assert_eq!(
        added.err().map(|error| error.to_string()),
        Some("`/items/echo` lists a body for 204 No Content, a status sent without one".to_owned())
    );
}
