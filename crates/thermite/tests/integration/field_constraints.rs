use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::{App, Json, Model, Query, RouteError, SchemaLocation, StatusCode, TestClient};
#[cfg(feature = "regex")]
use thermite::{Header, Path};

use crate::support::TestResult;
#[cfg(all(feature = "openapi", feature = "regex"))]
use crate::support::with_docs;

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    #[model(min_length = 1, max_length = 20)]
    name: String,
    #[model(max_length = 50)]
    description: Option<String>,
    #[model(gt = 0, multiple_of = 0.01)]
    price: f64,
    #[model(default = 1, ge = 1, le = 100)]
    quantity: u8,
    #[model(default, max_length = 3)]
    tags: BTreeSet<String>,
}

async fn create_item(Json(item): Json<Item>) -> Json<Item> {
    Json(item)
}

#[tokio::test]
async fn reports_every_broken_constraint_of_a_body_as_pydantic_does() -> TestResult {
    let client = TestClient::start(App::new().post("/items", create_item)?).await?;

    let created = client
        .post("/items")
        .json(&json!({"name": "Bolt", "price": 0.25, "tags": ["a", "a"]}))
        .send()
        .await?;
    let invalid = client
        .post("/items")
        .json(&json!({
            "name": "",
            "description": "x".repeat(51),
            "price": 0.255,
            "quantity": 300,
            "tags": ["a", "b", "c", "d"]
        }))
        .send()
        .await?;

    assert_eq!(
        created.json::<Value>()?,
        json!({"name": "Bolt", "description": null, "price": 0.25, "quantity": 1, "tags": ["a"]})
    );
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        invalid.json::<Value>()?,
        json!({"detail": [
            {
                "type": "string_too_short",
                "loc": ["body", "name"],
                "msg": "String should have at least 1 character",
                "input": "",
                "ctx": {"min_length": 1}
            },
            {
                "type": "string_too_long",
                "loc": ["body", "description"],
                "msg": "String should have at most 50 characters",
                "input": "x".repeat(51),
                "ctx": {"max_length": 50}
            },
            {
                "type": "multiple_of",
                "loc": ["body", "price"],
                "msg": "Input should be a multiple of 0.01",
                "input": 0.255,
                "ctx": {"multiple_of": 0.01}
            },
            {
                "type": "less_than_equal",
                "loc": ["body", "quantity"],
                "msg": "Input should be less than or equal to 100",
                "input": 300,
                "ctx": {"le": 100}
            },
            {
                "type": "too_long",
                "loc": ["body", "tags"],
                "msg": "Set should have at most 3 items after validation, not more",
                "input": ["a", "b", "c", "d"],
                "ctx": {"field_type": "Set", "max_length": 3, "actual_length": null}
            }
        ]})
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "regex")]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    #[model(gt = 0, le = 1000)]
    item_id: i64,
}

#[cfg(feature = "regex")]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    #[model(min_length = 3, pattern = "^[a-z]+$")]
    q: Option<String>,
    #[model(default, max_length = 2)]
    tag: Vec<String>,
}

#[cfg(feature = "regex")]
#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Client {
    #[model(min_length = 8)]
    x_token: String,
}

#[cfg(feature = "regex")]
async fn read_item(
    Path(path): Path<ItemPath>,
    Query(search): Query<Search>,
    Header(client): Header<Client>,
) -> String {
    format!(
        "{} {} {} {}",
        path.item_id,
        search.q.unwrap_or_default(),
        search.tag.join(","),
        client.x_token.len()
    )
}

#[cfg(feature = "regex")]
#[tokio::test]
async fn checks_the_constraints_of_path_query_and_header_parameters() -> TestResult {
    let client = TestClient::start(App::new().get("/items/{item_id}", read_item)?).await?;

    let found = client
        .get("/items/42?q=bolt&tag=a&tag=b")
        .header("x-token", "secret-token")
        .send()
        .await?;
    let invalid = client
        .get("/items/0?q=Bolt&tag=a&tag=b&tag=c")
        .header("x-token", "short")
        .send()
        .await?;

    assert_eq!(found.text()?, "42 bolt a,b 12");
    assert_eq!(
        invalid.json::<Value>()?,
        json!({"detail": [
            {
                "type": "greater_than",
                "loc": ["path", "item_id"],
                "msg": "Input should be greater than 0",
                "input": "0",
                "ctx": {"gt": 0}
            },
            {
                "type": "string_pattern_mismatch",
                "loc": ["query", "q"],
                "msg": "String should match pattern '^[a-z]+$'",
                "input": "Bolt",
                "ctx": {"pattern": "^[a-z]+$"}
            },
            {
                "type": "too_long",
                "loc": ["query", "tag"],
                "msg": "List should have at most 2 items after validation, not 3",
                "input": ["a", "b", "c"],
                "ctx": {"field_type": "List", "max_length": 2, "actual_length": 3}
            },
            {
                "type": "string_too_short",
                "loc": ["header", "x-token"],
                "msg": "String should have at least 8 characters",
                "input": "short",
                "ctx": {"min_length": 8}
            }
        ]})
    );
    client.stop().await;
    Ok(())
}

#[cfg(all(feature = "openapi", feature = "regex"))]
#[tokio::test]
async fn documents_the_constraints_beside_each_type() -> TestResult {
    let app = App::new()
        .post("/items", create_item)?
        .get("/items/{item_id}", read_item)?;
    let client = TestClient::start(with_docs(app)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    assert_eq!(
        document["components"]["schemas"]["Item"]["properties"],
        json!({
            "name": {"maxLength": 20, "minLength": 1, "title": "Name", "type": "string"},
            "description": {
                "anyOf": [{"maxLength": 50, "type": "string"}, {"type": "null"}],
                "title": "Description"
            },
            "price": {
                "exclusiveMinimum": 0,
                "multipleOf": 0.01,
                "title": "Price",
                "type": "number"
            },
            "quantity": {
                "default": 1,
                "maximum": 100,
                "minimum": 1,
                "title": "Quantity",
                "type": "integer"
            },
            "tags": {
                "default": [],
                "items": {"type": "string"},
                "maxItems": 3,
                "title": "Tags",
                "type": "array",
                "uniqueItems": true
            }
        })
    );
    let parameters = &document["paths"]["/items/{item_id}"]["get"]["parameters"];
    assert_eq!(
        parameters[0]["schema"],
        json!({"exclusiveMinimum": 0, "maximum": 1000, "title": "Item Id", "type": "integer"})
    );
    assert_eq!(
        parameters[1]["schema"],
        json!({
            "anyOf": [
                {"minLength": 3, "pattern": "^[a-z]+$", "type": "string"},
                {"type": "null"}
            ],
            "title": "Q"
        })
    );
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Flag {
    #[model(max_length = 3)]
    active: bool,
}

async fn read_flag(Query(flag): Query<Flag>) -> String {
    flag.active.to_string()
}

#[test]
fn refuses_a_constraint_on_a_type_it_does_not_apply_to() {
    let added = App::new().get("/flags", read_flag);

    assert_eq!(
        added.err(),
        Some(RouteError::InvalidConstraint {
            path: "/flags".to_owned(),
            location: SchemaLocation::Parameter(thermite::ParameterLocation::Query),
            reason: "`max_length` of `active` applies only to strings, lists, sets and maps"
                .to_owned()
        })
    );
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    #[model(gt = -3_000_000_000, le = 5_000_000_000)]
    size: i64,
}

async fn read_upload(Query(upload): Query<Upload>) -> String {
    upload.size.to_string()
}

#[tokio::test]
async fn takes_a_limit_wider_than_an_i32_as_written() -> TestResult {
    let client = TestClient::start(App::new().get("/uploads", read_upload)?).await?;

    let largest = client.get("/uploads?size=5000000000").send().await?;
    let too_large = client.get("/uploads?size=5000000001").send().await?;

    assert_eq!(largest.text()?, "5000000000");
    assert_eq!(
        too_large.json::<Value>()?["detail"][0]["ctx"],
        json!({"le": 5_000_000_000_i64})
    );
    client.stop().await;
    Ok(())
}
