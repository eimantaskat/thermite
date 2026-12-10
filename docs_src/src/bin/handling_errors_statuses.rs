// ANCHOR: imports
use std::error::Error;
use std::fmt;

use serde::Deserialize;
use thermite::{App, IntoResponse, Model, Path, RouteError, Server, get, routes};
// ANCHOR_END: imports

// ANCHOR: error
#[derive(Debug, IntoResponse)]
enum ItemError {
    #[response(status = 404)]
    NotFound,
    #[response(status = 409, description = "Name taken")]
    Taken(String),
}

impl fmt::Display for ItemError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("Item not found"),
            Self::Taken(name) => write!(formatter, "{name} is taken"),
        }
    }
}

impl Error for ItemError {}
// ANCHOR_END: error

// ANCHOR: handler
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[get("/items/{item_id}")]
async fn read_item(Path(ItemPath { item_id }): Path<ItemPath>) -> Result<String, ItemError> {
    match item_id.as_str() {
        "foo" => Ok("The Foo Wrestlers".to_owned()),
        "bar" => Err(ItemError::Taken(item_id)),
        _ => Err(ItemError::NotFound),
    }
}

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![read_item])
}
// ANCHOR_END: handler

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{StatusCode, TestClient};

    use super::*;

    #[tokio::test]
    async fn answers_the_status_of_each_variant() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let found = client.get("/items/foo").send().await?;
        let missing = client.get("/items/baz").send().await?;
        let taken = client.get("/items/bar").send().await?;

        assert_eq!(found.text()?, "The Foo Wrestlers");
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.text()?, r#"{"detail":"Item not found"}"#);
        assert_eq!(taken.status(), StatusCode::CONFLICT);
        assert_eq!(taken.text()?, r#"{"detail":"bar is taken"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these docs as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::{Value, json};
    use thermite::{DocsPaths, TestClient};

    use super::*;

    #[tokio::test]
    async fn lists_the_statuses_in_the_docs() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let document: Value = client.get("/openapi.json").send().await?.json()?;
        client.stop().await;

        let responses = &document["paths"]["/items/{item_id}"]["get"]["responses"];
        assert_eq!(responses["404"]["description"], "Not Found");
        assert_eq!(responses["409"]["description"], "Name taken");
        assert_eq!(
            responses["409"]["content"]["application/json"]["schema"],
            json!({
                "type": "object",
                "properties": {"detail": {"title": "Detail", "type": "string"}},
                "required": ["detail"]
            })
        );
        Ok(())
    }
}
