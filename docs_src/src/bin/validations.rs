// ANCHOR: imports
use std::error::Error;

use serde::{Deserialize, Serialize};
use thermite::{App, Json, Model, Path, Query, RouteError, Server, get, post, put, routes};
// ANCHOR_END: imports

// ANCHOR: query
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    #[model(min_length = 3, max_length = 50, pattern = "^fixedquery$")]
    q: Option<String>,
}

#[derive(Serialize, Model)]
struct Listed {
    item_id: String,
}

#[derive(Serialize, Model)]
struct Results {
    items: Vec<Listed>,
    q: Option<String>,
}

#[get("/items")]
async fn read_items(Query(search): Query<Search>) -> Json<Results> {
    let items = ["Foo", "Bar"].map(|item_id| Listed {
        item_id: item_id.to_owned(),
    });
    Json(Results {
        items: items.into(),
        q: search.q,
    })
}
// ANCHOR_END: query

// ANCHOR: numbers
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    #[model(gt = 0, le = 1000)]
    item_id: i64,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Size {
    #[model(gt = 0.0, lt = 10.5)]
    size: f64,
}

#[derive(Serialize, Model)]
struct Measured {
    item_id: i64,
    size: f64,
}

#[get("/items/{item_id}")]
async fn read_item(
    Path(ItemPath { item_id }): Path<ItemPath>,
    Query(Size { size }): Query<Size>,
) -> Json<Measured> {
    Json(Measured { item_id, size })
}
// ANCHOR_END: numbers

// ANCHOR: body
#[derive(Deserialize, Serialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    #[model(max_length = 300)]
    description: Option<String>,
    #[model(gt = 0.0)]
    price: f64,
    tax: Option<f64>,
    #[model(default, max_length = 5)]
    tags: Vec<String>,
}

#[derive(Serialize, Model)]
struct Updated {
    item_id: i64,
    item: Item,
}

#[put("/items/{item_id}")]
async fn update_item(
    Path(ItemPath { item_id }): Path<ItemPath>,
    Json(item): Json<Item>,
) -> Json<Updated> {
    Json(Updated { item_id, item })
}
// ANCHOR_END: body

// ANCHOR: password
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Account {
    username: String,
    #[model(password, min_length = 8)]
    password: String,
}

#[post("/accounts")]
async fn create_account(Json(account): Json<Account>) -> String {
    format!(
        "{} with {} characters",
        account.username,
        account.password.len()
    )
}
// ANCHOR_END: password

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new().routes(routes![read_items, read_item, update_item, create_account])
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
    use serde_json::json;
    use thermite::{StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn checks_each_constraint_before_the_handler_runs() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let found = client.get("/items/42?size=2.5").send().await?;
        let too_large = client.get("/items/1001?size=2.5").send().await?;

        assert_eq!(found.json::<Value>()?, json!({"item_id": 42, "size": 2.5}));
        assert_eq!(too_large.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            too_large.json::<Value>()?["detail"][0]["type"],
            "less_than_equal"
        );
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn a_query_matching_its_pattern_is_returned() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let matched = client.get("/items?q=fixedquery").send().await?;
        let without = client.get("/items").send().await?;

        assert_eq!(
            matched.text()?,
            r#"{"items":[{"item_id":"Foo"},{"item_id":"Bar"}],"q":"fixedquery"}"#
        );
        assert_eq!(
            without.text()?,
            r#"{"items":[{"item_id":"Foo"},{"item_id":"Bar"}],"q":null}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_query_too_short_or_off_pattern_fails() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let short: Value = client.get("/items?q=fq").send().await?.json()?;
        let other: Value = client.get("/items?q=nonfixedquery").send().await?.json()?;

        assert_eq!(
            short,
            json!({"detail": [{
                "type": "string_too_short",
                "loc": ["query", "q"],
                "msg": "String should have at least 3 characters",
                "input": "fq",
                "ctx": {"min_length": 3}
            }]})
        );
        assert_eq!(
            other,
            json!({"detail": [{
                "type": "string_pattern_mismatch",
                "loc": ["query", "q"],
                "msg": "String should match pattern '^fixedquery$'",
                "input": "nonfixedquery",
                "ctx": {"pattern": "^fixedquery$"}
            }]})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn numbers_out_of_range_fail_with_their_limit() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let invalid: Value = client.get("/items/0?size=10.5").send().await?.json()?;

        assert_eq!(
            invalid,
            json!({"detail": [
                {
                    "type": "greater_than",
                    "loc": ["path", "item_id"],
                    "msg": "Input should be greater than 0",
                    "input": "0",
                    "ctx": {"gt": 0}
                },
                {
                    "type": "less_than",
                    "loc": ["query", "size"],
                    "msg": "Input should be less than 10.5",
                    "input": "10.5",
                    "ctx": {"lt": 10.5}
                }
            ]})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_body_field_is_checked_like_a_parameter() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let updated = client
            .put("/items/5")
            .json(&json!({"name": "Foo", "price": 35.4, "tags": ["a"]}))
            .send()
            .await?;
        let invalid: Value = client
            .put("/items/5")
            .json(&json!({"name": "Foo", "price": -3, "tags": ["a", "b", "c", "d", "e", "f"]}))
            .send()
            .await?
            .json()?;

        assert_eq!(
            updated.text()?,
            r#"{"item_id":5,"item":{"name":"Foo","description":null,"price":35.4,"tax":null,"tags":["a"]}}"#
        );
        assert_eq!(
            invalid,
            json!({"detail": [
                {
                    "type": "greater_than",
                    "loc": ["body", "price"],
                    "msg": "Input should be greater than 0",
                    "input": -3,
                    "ctx": {"gt": 0.0}
                },
                {
                    "type": "too_long",
                    "loc": ["body", "tags"],
                    "msg": "List should have at most 5 items after validation, not 6",
                    "input": ["a", "b", "c", "d", "e", "f"],
                    "ctx": {"field_type": "List", "max_length": 5, "actual_length": 6}
                }
            ]})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_password_is_checked_but_never_echoed() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let created = client
            .post("/accounts")
            .json(&json!({"username": "ada", "password": "correct horse"}))
            .send()
            .await?;
        let too_short: Value = client
            .post("/accounts")
            .json(&json!({"username": "ada", "password": "hunter2"}))
            .send()
            .await?
            .json()?;
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(created.text()?, "ada with 13 characters");
        assert_eq!(
            too_short,
            json!({"detail": [{
                "type": "string_too_short",
                "loc": ["body", "password"],
                "msg": "String should have at least 8 characters",
                "input": "**********",
                "ctx": {"min_length": 8}
            }]})
        );
        assert_eq!(
            openapi["components"]["schemas"]["Account"]["properties"]["password"],
            json!({"type": "string", "format": "password", "minLength": 8, "title": "Password"})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_show_each_constraint() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            openapi["paths"]["/items"]["get"]["parameters"][0]["schema"],
            json!({
                "anyOf": [
                    {"maxLength": 50, "minLength": 3, "pattern": "^fixedquery$", "type": "string"},
                    {"type": "null"}
                ],
                "title": "Q"
            })
        );
        let parameters = &openapi["paths"]["/items/{item_id}"]["get"]["parameters"];
        assert_eq!(
            parameters[0]["schema"],
            json!({"exclusiveMinimum": 0, "maximum": 1000, "title": "Item Id", "type": "integer"})
        );
        assert_eq!(
            parameters[1]["schema"],
            json!({"exclusiveMaximum": 10.5, "exclusiveMinimum": 0.0, "title": "Size", "type": "number"})
        );
        assert_eq!(
            openapi["components"]["schemas"]["Item"]["properties"]["price"],
            json!({"exclusiveMinimum": 0.0, "title": "Price", "type": "number"})
        );
        client.stop().await;
        Ok(())
    }
}
