// ANCHOR: imports
use std::error::Error;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use thermite::{App, Json, Model, Patch, RouteError, Server, State, patch, routes};
// ANCHOR_END: imports

// ANCHOR: models
#[derive(Clone, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    description: Option<String>,
    price: f64,
    tax: Option<f64>,
}

#[derive(Default, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_missing")]
    #[model(max_length = 20)]
    description: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_missing")]
    #[model(ge = 0)]
    tax: Patch<f64>,
}
// ANCHOR_END: models

struct Stored(Mutex<Item>);

// ANCHOR: handler
#[patch("/item")]
async fn update_item(State(stored): State<Stored>, Json(change): Json<ItemChange>) -> Json<Item> {
    let mut item = stored.0.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = change.name {
        item.name = name;
    }
    change.description.apply_to(&mut item.description);
    change.tax.apply_to(&mut item.tax);
    Json(item.clone())
}
// ANCHOR_END: handler

fn app() -> Result<App, RouteError> {
    let item = Item {
        name: "Bolt".to_owned(),
        description: Some("A steel bolt".to_owned()),
        price: 0.25,
        tax: Some(0.05),
    };
    App::new()
        .state(Stored(Mutex::new(item)))
        .routes(routes![update_item])
}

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
    async fn changes_only_the_fields_sent() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client
            .patch("/item")
            .json(&json!({"description": null, "tax": 0.1}))
            .send()
            .await?;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.json::<Value>()?,
            json!({"name": "Bolt", "description": null, "price": 0.25, "tax": 0.1})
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

    // ANCHOR: client
    #[test]
    fn a_client_sends_only_the_fields_it_sets() -> Result<(), Box<dyn Error>> {
        let change = ItemChange {
            tax: Patch::Null,
            ..ItemChange::default()
        };

        assert_eq!(serde_json::to_string(&change)?, r#"{"tax":null}"#);
        Ok(())
    }
    // ANCHOR_END: client

    #[tokio::test]
    async fn a_field_left_out_keeps_its_value() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client
            .patch("/item")
            .json(&json!({"name": "Hex bolt"}))
            .send()
            .await?;

        assert_eq!(
            response.json::<Value>()?,
            json!({"name": "Hex bolt", "description": "A steel bolt", "price": 0.25, "tax": 0.05})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_value_is_checked_as_the_type_inside() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client
            .patch("/item")
            .json(&json!({"description": "A steel bolt, extra long", "tax": -1}))
            .send()
            .await?;

        assert_eq!(
            response.json::<Value>()?,
            json!({
              "detail": [
                {
                  "type": "string_too_long",
                  "loc": ["body", "description"],
                  "msg": "String should have at most 20 characters",
                  "input": "A steel bolt, extra long",
                  "ctx": {"max_length": 20}
                },
                {
                  "type": "greater_than_equal",
                  "loc": ["body", "tax"],
                  "msg": "Input should be greater than or equal to 0",
                  "input": -1,
                  "ctx": {"ge": 0.0}
                }
              ]
            })
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_value_of_the_wrong_type_or_an_unknown_field_answers_422()
    -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client
            .patch("/item")
            .json(&json!({"tax": "none", "colour": "red"}))
            .send()
            .await?;

        assert_eq!(
            response.json::<Value>()?,
            json!({
              "detail": [
                {
                  "type": "float_type",
                  "loc": ["body", "tax"],
                  "msg": "Input should be a valid number",
                  "input": "none"
                },
                {
                  "type": "extra_forbidden",
                  "loc": ["body", "colour"],
                  "msg": "Extra inputs are not permitted",
                  "input": "red"
                }
              ]
            })
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_show_a_patch_field_as_not_required_and_nullable() -> Result<(), Box<dyn Error>>
    {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            openapi["components"]["schemas"]["ItemChange"],
            json!({
              "additionalProperties": false,
              "properties": {
                "name": {
                  "anyOf": [{"type": "string"}, {"type": "null"}],
                  "title": "Name"
                },
                "description": {
                  "anyOf": [{"maxLength": 20, "type": "string"}, {"type": "null"}],
                  "title": "Description"
                },
                "tax": {
                  "anyOf": [{"minimum": 0, "type": "number"}, {"type": "null"}],
                  "title": "Tax"
                }
              },
              "title": "ItemChange",
              "type": "object"
            })
        );
        client.stop().await;
        Ok(())
    }
}
