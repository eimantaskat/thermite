// ANCHOR: imports
use std::error::Error;

use thermite::{
    App, Contact, DocsPaths, ExternalDocs, License, RouteError, Router, Server, Tag, get, routes,
};
// ANCHOR_END: imports

// ANCHOR: app
const DESCRIPTION: &str = "ChimichangApp API helps you do awesome stuff. 🚀

## Items

You can **read items**.

## Users

You will be able to:

* **Create users** (_not implemented_).
* **Read users** (_not implemented_).";

fn metadata() -> App {
    App::new()
        .title("ChimichangApp")
        .summary("Deadpool's favorite app. Nuff said.")
        .description(DESCRIPTION)
        .version("0.0.1")
        .terms_of_service("http://example.com/terms/")
        .contact(
            Contact::new()
                .name("Deadpoolio the Amazing")
                .url("http://x-force.example.com/contact/")
                .email("dp@x-force.example.com"),
        )
        .license(License::spdx("Apache 2.0", "Apache-2.0"))
}
// ANCHOR_END: app

// ANCHOR: tags
#[get("/users")]
async fn read_users() -> &'static str {
    "the users"
}

#[get("/items")]
async fn read_items() -> &'static str {
    "the items"
}

fn tagged() -> App {
    metadata()
        .tag_metadata(
            Tag::new("users")
                .description("Operations with users. The **login** logic is also here."),
        )
        .tag_metadata(
            Tag::new("items")
                .description("Manage items. So _fancy_ they have their own docs.")
                .external_docs(
                    ExternalDocs::new("https://example.com/items/")
                        .description("Items external docs"),
                ),
        )
}
// ANCHOR_END: tags

// ANCHOR: urls
fn app() -> Result<App, RouteError> {
    let users = Router::new().tag("users").routes(routes![read_users]);
    let items = Router::new().tag("items").routes(routes![read_items]);
    tagged()
        .docs(
            DocsPaths::new()
                .openapi("/api/v1/openapi.json")
                .swagger_ui("/documentation"),
        )
        .include_router(users)?
        .include_router(items)
}
// ANCHOR_END: urls

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn serves_the_docs_at_the_paths_given() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let docs = client.get("/documentation").send().await?;
        let schema: Value = client.get("/api/v1/openapi.json").send().await?.json()?;
        let old_docs = client.get("/docs").send().await?;
        let redoc = client.get("/redoc").send().await?;

        assert_eq!(docs.status(), StatusCode::OK);
        assert_eq!(schema["info"]["title"], "ChimichangApp");
        assert_eq!(schema["tags"][0]["name"], "users");
        assert_eq!(old_docs.status(), StatusCode::NOT_FOUND);
        assert_eq!(redoc.status(), StatusCode::NOT_FOUND);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers and parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn the_schema_carries_the_metadata() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let openapi: Value = client.get("/api/v1/openapi.json").send().await?.json()?;
        let docs = client.get("/documentation").send().await?;

        assert_eq!(
            openapi["info"],
            json!({
                "title": "ChimichangApp",
                "summary": "Deadpool's favorite app. Nuff said.",
                "description": DESCRIPTION,
                "termsOfService": "http://example.com/terms/",
                "contact": {
                    "name": "Deadpoolio the Amazing",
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
                {
                    "name": "users",
                    "description": "Operations with users. The **login** logic is also here."
                },
                {
                    "name": "items",
                    "description": "Manage items. So _fancy_ they have their own docs.",
                    "externalDocs": {
                        "description": "Items external docs",
                        "url": "https://example.com/items/"
                    }
                }
            ])
        );
        assert_eq!(openapi["paths"]["/users"]["get"]["tags"], json!(["users"]));
        let page = docs.text()?;
        assert!(page.contains("<title>ChimichangApp - Swagger UI</title>"));
        assert!(page.contains("/api/v1/openapi.json"));
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn serves_only_what_is_named() -> Result<(), Box<dyn Error>> {
        let app = App::new()
            .docs(DocsPaths::new().redoc("/redoc"))
            .routes(routes![read_users])?;
        let hidden = App::new().routes(routes![read_users])?;
        let client = TestClient::start(app).await?;
        let hidden_client = TestClient::start(hidden).await?;

        let docs = client.get("/docs").send().await?;
        let redoc = client.get("/redoc").send().await?;
        let schema: Value = client.get("/openapi.json").send().await?.json()?;
        let hidden_docs = hidden_client.get("/docs").send().await?;
        let hidden_redoc = hidden_client.get("/redoc").send().await?;
        let hidden_schema = hidden_client.get("/openapi.json").send().await?;

        assert_eq!(docs.status(), StatusCode::NOT_FOUND);
        assert!(redoc.text()?.contains("<title>Thermite - ReDoc</title>"));
        assert_eq!(
            schema["info"],
            json!({"title": "Thermite", "version": "0.1.0"})
        );
        assert_eq!(hidden_docs.status(), StatusCode::NOT_FOUND);
        assert_eq!(hidden_redoc.status(), StatusCode::NOT_FOUND);
        assert_eq!(hidden_schema.status(), StatusCode::NOT_FOUND);
        client.stop().await;
        hidden_client.stop().await;
        Ok(())
    }
}
