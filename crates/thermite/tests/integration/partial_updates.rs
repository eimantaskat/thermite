use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::{App, Form, Json, Model, Patch, Query, RouteError, StatusCode, TestClient};

use crate::support::TestResult;
#[cfg(feature = "openapi")]
use crate::support::with_docs;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemChange {
    #[serde(default)]
    description: Patch<String>,
    #[serde(default)]
    price: Patch<f64>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct LimitedChange {
    #[serde(default)]
    #[model(max_length = 3)]
    description: Patch<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct NestedChange {
    changes: Vec<ItemChange>,
}

fn described(change: &ItemChange) -> String {
    format!("{:?} {:?}", change.description, change.price)
}

async fn change_item(Json(change): Json<ItemChange>) -> String {
    described(&change)
}

async fn change_limited(Json(change): Json<LimitedChange>) -> String {
    format!("{:?}", change.description)
}

async fn change_many(Json(change): Json<NestedChange>) -> String {
    let described: Vec<_> = change.changes.iter().map(described).collect();
    described.join(", ")
}

fn app() -> Result<App, RouteError> {
    App::new()
        .patch("/items", change_item)?
        .patch("/limited", change_limited)?
        .patch("/many", change_many)
}

async fn sent(
    client: &TestClient,
    path: &str,
    body: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let response = client.patch(path).json(body).send().await?;
    assert_eq!(response.status(), StatusCode::OK, "{body}");
    Ok(response.text()?.to_owned())
}

#[tokio::test]
async fn tells_a_field_left_out_from_null_and_from_a_value() -> TestResult {
    let client = TestClient::start(app()?).await?;

    assert_eq!(
        sent(&client, "/items", &json!({})).await?,
        "Missing Missing"
    );
    assert_eq!(
        sent(&client, "/items", &json!({"description": null})).await?,
        "Null Missing"
    );
    assert_eq!(
        sent(
            &client,
            "/items",
            &json!({"price": 2.5, "description": "Bolt"})
        )
        .await?,
        "Value(\"Bolt\") Value(2.5)"
    );
    assert_eq!(
        sent(&client, "/limited", &json!({"description": null})).await?,
        "Null"
    );
    assert_eq!(
        sent(&client, "/limited", &json!({"description": "abc"})).await?,
        "Value(\"abc\")"
    );
    assert_eq!(sent(&client, "/limited", &json!({})).await?, "Missing");
    assert_eq!(
        sent(&client, "/many", &json!({"changes": [{}, {"price": null}]})).await?,
        "Missing Missing, Missing Null"
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn validates_a_value_as_the_inner_type_and_its_constraints() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let wrong_type = client
        .patch("/items")
        .json(&json!({"price": "cheap"}))
        .send()
        .await?;
    let one_past = client
        .patch("/limited")
        .json(&json!({"description": "abcd"}))
        .send()
        .await?;

    assert_eq!(wrong_type.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        wrong_type.json::<Value>()?,
        json!({"detail": [{
            "type": "float_type",
            "loc": ["body", "price"],
            "msg": "Input should be a valid number",
            "input": "cheap"
        }]})
    );
    assert_eq!(one_past.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        one_past.json::<Value>()?,
        json!({"detail": [{
            "type": "string_too_long",
            "loc": ["body", "description"],
            "msg": "String should have at most 3 characters",
            "input": "abcd",
            "ctx": {"max_length": 3}
        }]})
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_a_patch_field_as_not_required_and_nullable() -> TestResult {
    let client = TestClient::start(with_docs(app()?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let schemas = &document["components"]["schemas"];
    assert_eq!(
        schemas["LimitedChange"],
        json!({
            "additionalProperties": false,
            "properties": {
                "description": {
                    "anyOf": [{"maxLength": 3, "type": "string"}, {"type": "null"}],
                    "title": "Description"
                }
            },
            "title": "LimitedChange",
            "type": "object"
        })
    );
    assert_eq!(schemas["ItemChange"].get("required"), None);
    client.stop().await;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Shown {
    #[serde(default, skip_serializing_if = "Patch::is_missing")]
    description: Patch<String>,
}

async fn show() -> Json<Shown> {
    Json(Shown {
        description: Patch::Missing,
    })
}

#[test]
fn refuses_a_patch_field_in_a_response() {
    let added = App::new().get("/items", show);

    assert_eq!(
        added.err(),
        Some(RouteError::KeptMissingInResponse {
            path: "/items".to_owned(),
            status: StatusCode::OK,
            name: "description".to_owned(),
        })
    );
}

async fn search(Query(change): Query<ItemChange>) -> String {
    described(&change)
}

async fn submit(Form(change): Form<ItemChange>) -> String {
    described(&change)
}

#[test]
fn refuses_a_patch_field_in_a_query_or_a_form() {
    let query = App::new().get("/items", search);
    let form = App::new().post("/items", submit);

    assert_eq!(
        query.err(),
        Some(RouteError::UnsupportedParameterType {
            path: "/items".to_owned(),
            location: thermite::ParameterLocation::Query,
            name: "description".to_owned(),
        })
    );
    assert_eq!(
        form.err(),
        Some(RouteError::UnsupportedFormFieldType {
            path: "/items".to_owned(),
            name: "description".to_owned(),
        })
    );
}

#[derive(Deserialize, Model)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenamedChange {
    #[serde(default)]
    display_name: Patch<String>,
}

#[derive(Deserialize, Model)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenamedLimitedChange {
    #[serde(default)]
    #[model(max_length = 3)]
    short_code: Patch<String>,
}

#[derive(Debug, PartialEq, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Address {
    city: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ContactChange {
    #[serde(default)]
    address: Patch<Address>,
}

async fn change_renamed(Json(change): Json<RenamedChange>) -> String {
    format!("{:?}", change.display_name)
}

async fn change_renamed_limited(Json(change): Json<RenamedLimitedChange>) -> String {
    format!("{:?}", change.short_code)
}

async fn change_contact(Json(change): Json<ContactChange>) -> String {
    format!("{:?}", change.address)
}

// a body with a constraint is validated, one without is read by serde directly
#[tokio::test]
async fn reads_a_renamed_patch_field_with_or_without_constraints() -> TestResult {
    let app = App::new()
        .patch("/renamed", change_renamed)?
        .patch("/renamed/limited", change_renamed_limited)?;
    let client = TestClient::start(app).await?;

    for path in ["/renamed", "/renamed/limited"] {
        let name = if path == "/renamed" {
            "displayName"
        } else {
            "shortCode"
        };
        assert_eq!(sent(&client, path, &json!({})).await?, "Missing");
        assert_eq!(sent(&client, path, &json!({name: null})).await?, "Null");
        assert_eq!(
            sent(&client, path, &json!({name: "abc"})).await?,
            "Value(\"abc\")"
        );
        let snake_case = if path == "/renamed" {
            "display_name"
        } else {
            "short_code"
        };
        let unrenamed = client
            .patch(path)
            .json(&json!({snake_case: "abc"}))
            .send()
            .await?;
        assert_eq!(unrenamed.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reads_a_patch_of_a_model_left_out_null_or_given() -> TestResult {
    let client = TestClient::start(App::new().patch("/contact", change_contact)?).await?;

    assert_eq!(sent(&client, "/contact", &json!({})).await?, "Missing");
    assert_eq!(
        sent(&client, "/contact", &json!({"address": null})).await?,
        "Null"
    );
    assert_eq!(
        sent(
            &client,
            "/contact",
            &json!({"address": {"city": "Vilnius"}})
        )
        .await?,
        "Value(Address { city: \"Vilnius\" })"
    );
    let incomplete = client
        .patch("/contact")
        .json(&json!({"address": {}}))
        .send()
        .await?;
    assert_eq!(
        incomplete.json::<Value>()?,
        json!({"detail": [{
            "type": "missing",
            "loc": ["body", "address", "city"],
            "msg": "Field required",
            "input": {}
        }]})
    );
    client.stop().await;
    Ok(())
}
