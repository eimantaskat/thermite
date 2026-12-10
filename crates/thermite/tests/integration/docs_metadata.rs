use serde::Serialize;
use serde_json::json;
#[cfg(feature = "docs-ui")]
use thermite::http::header::CONTENT_TYPE;
#[cfg(feature = "websocket")]
use thermite::websocket;
use thermite::{
    App, Contact, ExternalDocs, Json, License, Method, Model, Route, Router, Tag, TestClient,
    Value, delete, get, post, routes,
};
#[cfg(feature = "docs-ui")]
use thermite::{DocsPaths, StatusCode};

use crate::support::{TestResult, with_docs};

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Item {
    name: String,
}

/// Create an item with all the information:
///
/// - **name**: each item must have a name
///     - and it is shown as written
#[post(
    "/items",
    status = 201,
    tags("items"),
    response_description = "The created item"
)]
async fn create_item() -> Json<Item> {
    Json(Item {
        name: "Foo".to_owned(),
    })
}

/**
 * Delete an item.
 *
 * - **name**: the item's name
 *     - as it was created
 */
#[delete("/items")]
async fn delete_item() {}

/// Kept for rustdoc
#[get(
    "/items",
    tags("items", "shop"),
    summary = "Read the items",
    description = "Every item",
    operation_id = "readItems"
)]
async fn read_items() -> &'static str {
    "the items"
}

#[deprecated = "use /items"]
#[get("/elements")]
async fn read_elements() -> &'static str {
    "the elements"
}

#[get("/hidden", include_in_schema = false)]
async fn hidden() -> &'static str {
    "still here"
}

#[cfg(feature = "websocket")]
/// Not in the docs, as in FastAPI
#[websocket("/chat")]
async fn chat(_socket: thermite::WebSocket) {}

fn app() -> App {
    App::new()
        .title("ChimichangApp")
        .summary("Deadpool's favorite app")
        .description("Does *awesome* stuff")
        .version("0.0.1")
        .terms_of_service("http://example.com/terms/")
        .contact(
            Contact::new()
                .name("Deadpoolio")
                .url("http://x-force.example.com/contact/")
                .email("dp@x-force.example.com"),
        )
        .license(License::spdx("Apache 2.0", "Apache-2.0"))
        .tag_metadata(Tag::new("users").description("Operations with users"))
        .tag_metadata(
            Tag::new("items")
                .description("Manage items")
                .external_docs(ExternalDocs::new("https://example.com/").description("Items docs")),
        )
}

async fn openapi(app: App) -> Result<Value, Box<dyn std::error::Error>> {
    let client = TestClient::start(with_docs(app)).await?;
    let openapi = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;
    Ok(openapi)
}

#[tokio::test]
async fn lists_the_app_metadata_and_its_tags() -> TestResult {
    let openapi = openapi(app()).await?;

    assert_eq!(
        openapi["info"],
        json!({
            "title": "ChimichangApp",
            "summary": "Deadpool's favorite app",
            "description": "Does *awesome* stuff",
            "termsOfService": "http://example.com/terms/",
            "contact": {
                "name": "Deadpoolio",
                "url": "http://x-force.example.com/contact/",
                "email": "dp@x-force.example.com"
            },
            "license": {"name": "Apache 2.0", "identifier": "Apache-2.0"},
            "version": "0.0.1"
        })
    );
    assert_eq!(
        openapi["tags"],
        json!([
            {"name": "users", "description": "Operations with users"},
            {
                "name": "items",
                "description": "Manage items",
                "externalDocs": {"description": "Items docs", "url": "https://example.com/"}
            }
        ])
    );
    Ok(())
}

#[tokio::test]
async fn describes_a_route_with_its_doc_comment_and_response_description() -> TestResult {
    let openapi = openapi(app().routes(routes![create_item])?).await?;

    let operation = &openapi["paths"]["/items"]["post"];
    assert_eq!(operation["tags"], json!(["items"]));
    assert_eq!(operation["summary"], "Create Item");
    assert_eq!(
        operation["description"],
        "Create an item with all the information:\n\n- **name**: each item must have a name\n    - and it is shown as written"
    );
    assert_eq!(
        operation["responses"]["201"]["description"],
        "The created item"
    );
    Ok(())
}

#[tokio::test]
async fn describes_a_route_with_its_block_doc_comment_without_its_stars() -> TestResult {
    let openapi = openapi(app().routes(routes![delete_item])?).await?;

    assert_eq!(
        openapi["paths"]["/items"]["delete"]["description"],
        "Delete an item.\n\n- **name**: the item's name\n    - as it was created"
    );
    Ok(())
}

#[tokio::test]
async fn explicit_settings_replace_what_the_handler_gives() -> TestResult {
    let openapi = openapi(app().routes(routes![read_items])?).await?;

    let operation = &openapi["paths"]["/items"]["get"];
    assert_eq!(operation["tags"], json!(["items", "shop"]));
    assert_eq!(operation["summary"], "Read the items");
    assert_eq!(operation["description"], "Every item");
    assert_eq!(operation["operationId"], "readItems");
    assert!(operation.get("deprecated").is_none());
    Ok(())
}

#[tokio::test]
async fn marks_a_deprecated_handler_and_leaves_out_a_hidden_one_while_serving_both() -> TestResult {
    let app = app().routes(routes![read_elements, hidden])?;
    #[cfg(feature = "websocket")]
    let app = app.routes(routes![chat])?;
    let client = TestClient::start(with_docs(app)).await?;

    let openapi: Value = client.get("/openapi.json").send().await?.json()?;
    let elements = client.get("/elements").send().await?;
    let hidden = client.get("/hidden").send().await?;

    assert_eq!(openapi["paths"]["/elements"]["get"]["deprecated"], true);
    let paths: Vec<&String> = openapi["paths"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(paths, ["/elements"]);
    assert_eq!(elements.text()?, "the elements");
    assert_eq!(hidden.text()?, "still here");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_built_by_hand_takes_the_same_settings() -> TestResult {
    let route = Route::new(Method::GET, "/users", || async { "the users" })
        .tag("people")
        .summary("Read the users")
        .description("All of them")
        .response_description("The users")
        .operation_id("readUsers")
        .deprecated();
    let router = Router::new().tag("users").routes([route]);
    let hidden = Route::new(Method::GET, "/secret", || async { "hidden" }).excluded_from_schema();

    let openapi = openapi(app().include_router(router)?.routes([hidden])?).await?;

    assert_eq!(
        openapi["paths"],
        json!({
            "/users": {
                "get": {
                    "tags": ["users", "people"],
                    "summary": "Read the users",
                    "description": "All of them",
                    "operationId": "readUsers",
                    "responses": {
                        "200": {"description": "The users", "content": {"text/plain": {"schema": {"type": "string"}}}}
                    },
                    "deprecated": true
                }
            }
        })
    );
    Ok(())
}

#[cfg(feature = "docs-ui")]
#[tokio::test]
async fn serves_each_docs_page_only_where_named() -> TestResult {
    let both = TestClient::start(
        App::new()
            .title("Todos")
            .docs(DocsPaths::new().swagger_ui("/docs").redoc("/redoc")),
    )
    .await?;
    let redoc_only =
        TestClient::start(App::new().docs(DocsPaths::new().redoc("/reference"))).await?;

    let redoc = both.get("/redoc").send().await?;
    let moved_redoc = redoc_only.get("/reference").send().await?;
    let no_swagger_ui = redoc_only.get("/docs").send().await?;
    let no_default_redoc = redoc_only.get("/redoc").send().await?;

    assert_eq!(redoc.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    let page = redoc.text()?;
    assert!(page.contains("<title>Todos - ReDoc</title>"));
    assert!(page.contains(r#"<redoc spec-url="/openapi.json"></redoc>"#));
    assert_eq!(moved_redoc.status(), StatusCode::OK);
    assert_eq!(no_swagger_ui.status(), StatusCode::NOT_FOUND);
    assert_eq!(no_default_redoc.status(), StatusCode::NOT_FOUND);
    both.stop().await;
    redoc_only.stop().await;
    Ok(())
}
