// ANCHOR: imports
use std::error::Error;

use serde::{Deserialize, Serialize};
use thermite::{App, Json, Method, Model, Route, RouteError, Server, get, post, routes};
// ANCHOR_END: imports

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    description: Option<String>,
    price: f64,
}

// ANCHOR: tags
#[get("/items/", tags("items"))]
async fn read_items() -> Json<Vec<Item>> {
    Json(Vec::new())
}

#[get("/users/", tags("users"))]
async fn read_users() -> Json<Vec<String>> {
    Json(vec!["Rick".to_owned(), "Morty".to_owned()])
}
// ANCHOR_END: tags

// ANCHOR: doc_comment
/// Create an item with all the information:
///
/// - **name**: each item must have a name
/// - **description**: a long description
/// - **price**: required
#[post(
    "/items/",
    status = 201,
    tags("items"),
    summary = "Create an item",
    response_description = "The created item"
)]
async fn create_item(Json(item): Json<Item>) -> Json<Item> {
    Json(item)
}
// ANCHOR_END: doc_comment

// ANCHOR: deprecated
#[deprecated = "read /items/ instead"]
#[get("/elements/", tags("items"))]
async fn read_elements() -> Json<Vec<Item>> {
    Json(Vec::new())
}
// ANCHOR_END: deprecated

// ANCHOR: advanced
#[get("/products/", operation_id = "some_specific_id_you_define")]
async fn read_products() -> Json<Vec<Item>> {
    Json(Vec::new())
}

#[get("/health", include_in_schema = false)]
async fn health() -> &'static str {
    "ok"
}
// ANCHOR_END: advanced

// ANCHOR: by_hand
fn status_route() -> Route {
    Route::new(Method::GET, "/status", || async { "running" })
        .tag("status")
        .summary("Is the app running")
        .description("Answers `running` while the app serves requests.")
}
// ANCHOR_END: by_hand

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new()
        .routes(routes![
            read_items,
            read_users,
            create_item,
            read_elements,
            read_products,
            health
        ])?
        .routes([status_route()])
}
// ANCHOR_END: app

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{DocsPaths, StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn documents_each_route_as_its_settings_say() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;
        let health = client.get("/health").send().await?;

        let create = &openapi["paths"]["/items/"]["post"];
        assert_eq!(create["summary"], "Create an item");
        assert_eq!(
            create["responses"]["201"]["description"],
            "The created item"
        );
        assert_eq!(openapi["paths"]["/elements/"]["get"]["deprecated"], true);
        assert!(openapi["paths"].get("/health").is_none());
        assert_eq!(health.status(), StatusCode::OK);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn shows_the_doc_comment_and_the_settings() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        let paths = &openapi["paths"];
        assert_eq!(paths["/items/"]["get"]["tags"], json!(["items"]));
        assert_eq!(paths["/users/"]["get"]["tags"], json!(["users"]));
        assert_eq!(
            paths["/items/"]["post"]["description"],
            "Create an item with all the information:\n\n- **name**: each item must have a name\n- **description**: a long description\n- **price**: required"
        );
        assert_eq!(
            paths["/products/"]["get"]["operationId"],
            "some_specific_id_you_define"
        );
        assert_eq!(
            paths["/status"]["get"],
            json!({
                "tags": ["status"],
                "summary": "Is the app running",
                "description": "Answers `running` while the app serves requests.",
                "operationId": "status_get",
                "responses": {
                    "200": {
                        "description": "Successful Response",
                        "content": {"text/plain": {"schema": {"type": "string"}}}
                    }
                }
            })
        );
        client.stop().await;
        Ok(())
    }
}
