// ANCHOR: readme
use serde::{Deserialize, Serialize};
use thermite::{App, DocsPaths, Json, Model, RouteError, Server, get, post, routes};

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    #[model(min_length = 1, max_length = 50)]
    name: String,
    #[model(gt = 0.0)]
    price: f64,
}

#[get("/")]
async fn root() -> &'static str {
    "Hello World"
}

#[post("/items")]
async fn create_item(Json(item): Json<Item>) -> Json<Item> {
    Json(item)
}

fn app() -> Result<App, RouteError> {
    App::new()
        .docs(DocsPaths::new().swagger_ui("/docs"))
        .routes(routes![root, create_item])
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}
// ANCHOR_END: readme

#[cfg(test)]
mod tests {
    use std::error::Error;

    use serde_json::json;
    use thermite::{StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn root_answers_hello_world() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client.get("/").send().await?;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text()?, "Hello World");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn accepts_an_item_with_a_positive_price() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let item = json!({"name": "Foo", "price": 3.5});

        let response = client.post("/items").json(&item).send().await?;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>()?, item);
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn refuses_a_price_that_is_not_positive_with_422() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client
            .post("/items")
            .json(&json!({"name": "Foo", "price": 0}))
            .send()
            .await?;

        assert_eq!(response.status(), 422);
        let detail = &response.json::<Value>()?["detail"][0];
        assert_eq!(detail["loc"], json!(["body", "price"]));
        assert_eq!(detail["type"], "greater_than");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn serves_swagger_ui_at_docs() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client.get("/docs").send().await?;

        assert_eq!(response.status(), StatusCode::OK);
        client.stop().await;
        Ok(())
    }

    #[test]
    fn the_readme_shows_this_program() -> Result<(), Box<dyn Error>> {
        // git may check either file out with CRLF line endings on Windows
        let source = include_str!("readme.rs").replace("\r\n", "\n");
        let readme = include_str!("../../../README.md").replace("\r\n", "\n");
        let anchor = "// ANCHOR: readme\n";
        let start = source.find(anchor).ok_or("no start anchor")? + anchor.len();
        let end = source
            .find("// ANCHOR_END: readme")
            .ok_or("no end anchor")?;

        assert!(
            readme.contains(&format!("```rust\n{}```", &source[start..end])),
            "README.md's example differs from docs_src/src/bin/readme.rs"
        );
        Ok(())
    }
}
