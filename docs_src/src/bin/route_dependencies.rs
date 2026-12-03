// written as async fns, as a dependency that reads a database would be
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::error::Error;

use serde::{Deserialize, Serialize};
use thermite::{
    App, Dependency, Handler, Header, HttpError, Json, Model, RouteError, Server, StatusCode, get,
    routes,
};
// ANCHOR_END: imports

// ANCHOR: dependencies
#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct TokenHeader {
    x_token: String,
}

#[derive(Clone)]
struct VerifiedToken;

impl Dependency for VerifiedToken {
    type Needs = Header<TokenHeader>;
    type Rejection = HttpError;

    async fn resolve(Header(header): Header<TokenHeader>) -> Result<Self, HttpError> {
        if header.x_token == "fake-super-secret-token" {
            Ok(Self)
        } else {
            Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "X-Token header invalid",
            ))
        }
    }
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct KeyHeader {
    x_key: String,
}

#[derive(Clone)]
struct VerifiedKey;

impl Dependency for VerifiedKey {
    type Needs = Header<KeyHeader>;
    type Rejection = HttpError;

    async fn resolve(Header(header): Header<KeyHeader>) -> Result<Self, HttpError> {
        if header.x_key == "fake-super-secret-key" {
            Ok(Self)
        } else {
            Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "X-Key header invalid",
            ))
        }
    }
}
// ANCHOR_END: dependencies

// ANCHOR: route
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Item {
    item: String,
}

#[get("/items", dependencies(VerifiedToken, VerifiedKey))]
async fn read_items() -> Json<Vec<Item>> {
    Json(vec![
        Item {
            item: "Foo".to_owned(),
        },
        Item {
            item: "Bar".to_owned(),
        },
    ])
}
// ANCHOR_END: route

// ANCHOR: method
async fn read_reports() -> &'static str {
    "the reports"
}

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![read_items])?.get(
        "/reports",
        read_reports
            .dependency::<VerifiedToken>()
            .dependency::<VerifiedKey>(),
    )
}
// ANCHOR_END: method

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn both_forms_check_the_token_and_the_key() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let items = client
            .get("/items")
            .header("x-token", "fake-super-secret-token")
            .header("x-key", "fake-super-secret-key")
            .send()
            .await?;
        let wrong_key = client
            .get("/reports")
            .header("x-token", "fake-super-secret-token")
            .header("x-key", "guess")
            .send()
            .await?;

        assert_eq!(items.text()?, r#"[{"item":"Foo"},{"item":"Bar"}]"#);
        assert_eq!(wrong_key.status(), StatusCode::BAD_REQUEST);
        assert_eq!(wrong_key.text()?, r#"{"detail":"X-Key header invalid"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers and parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn a_route_runs_its_dependencies_in_order() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let items = client
            .get("/items")
            .header("x-token", "fake-super-secret-token")
            .header("x-key", "fake-super-secret-key")
            .send()
            .await?;
        let both_wrong = client
            .get("/items")
            .header("x-token", "guess")
            .header("x-key", "guess")
            .send()
            .await?;
        let missing = client.get("/items").send().await?;

        assert_eq!(items.text()?, r#"[{"item":"Foo"},{"item":"Bar"}]"#);
        assert_eq!(both_wrong.status(), StatusCode::BAD_REQUEST);
        assert_eq!(both_wrong.text()?, r#"{"detail":"X-Token header invalid"}"#);
        assert_eq!(
            missing.text()?,
            r#"{"detail":[{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null},{"type":"missing","loc":["header","x-key"],"msg":"Field required","input":null}]}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_list_the_headers_on_the_route() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        let names: Vec<&Value> = openapi["paths"]["/items"]["get"]["parameters"]
            .as_array()
            .ok_or("no parameters")?
            .iter()
            .map(|parameter| &parameter["name"])
            .collect();
        assert_eq!(names, [&json!("x-token"), &json!("x-key")]);
        client.stop().await;
        Ok(())
    }
}
