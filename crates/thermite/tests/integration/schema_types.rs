use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::{App, Json, Model, Path, Query, Schema, StatusCode, TestClient, ToSchema};

use crate::support::TestResult;
#[cfg(feature = "openapi")]
use crate::support::with_docs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Model)]
#[serde(rename_all = "lowercase")]
enum ModelName {
    Alexnet,
    Resnet,
    #[serde(rename = "lenet-5")]
    Lenet,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ModelPath {
    model_name: ModelName,
}

async fn get_model(Path(path): Path<ModelPath>) -> Json<ModelName> {
    Json(path.model_name)
}

#[test]
fn an_enum_of_unit_variants_is_a_string_enum() {
    assert_eq!(
        ModelName::schema(),
        Schema::enumeration("ModelName", ["alexnet", "resnet", "lenet-5"])
    );
}

#[tokio::test]
async fn reads_an_enum_from_the_path_and_lists_its_values_when_it_fails() -> TestResult {
    let client = TestClient::start(App::new().get("/models/{model_name}", get_model)?).await?;

    let found = client.get("/models/lenet-5").send().await?;
    let unknown = client.get("/models/vgg").send().await?;

    assert_eq!(found.json::<ModelName>()?, ModelName::Lenet);
    assert_eq!(unknown.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        unknown.json::<Value>()?,
        json!({"detail": [{
            "type": "enum",
            "loc": ["path", "model_name"],
            "msg": "Input should be 'alexnet', 'resnet' or 'lenet-5'",
            "input": "vgg",
            "ctx": {"expected": "'alexnet', 'resnet' or 'lenet-5'"}
        }]})
    );
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Order {
    quantity: u8,
    #[model(default)]
    tags: BTreeSet<String>,
}

async fn order(Query(order): Query<Order>) -> String {
    let tags: Vec<String> = order.tags.into_iter().collect();
    format!("{} {}", order.quantity, tags.join(","))
}

#[tokio::test]
async fn keeps_an_integer_to_its_width_and_collects_a_set_from_the_query() -> TestResult {
    let client = TestClient::start(App::new().get("/orders", order)?).await?;

    let ordered = client
        .get("/orders?quantity=255&tags=b&tags=a&tags=b")
        .send()
        .await?;
    let too_many = client.get("/orders?quantity=256").send().await?;
    let negative = client.get("/orders?quantity=-1").send().await?;

    assert_eq!(ordered.text()?, "255 a,b");
    assert_eq!(
        too_many.json::<Value>()?["detail"][0],
        json!({
            "type": "less_than_equal",
            "loc": ["query", "quantity"],
            "msg": "Input should be less than or equal to 255",
            "input": "256",
            "ctx": {"le": 255}
        })
    );
    assert_eq!(
        negative.json::<Value>()?["detail"][0]["msg"],
        "Input should be greater than or equal to 0"
    );
    client.stop().await;
    Ok(())
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Inventory {
    counts: BTreeMap<String, u32>,
    labels: HashSet<String>,
    #[model(default)]
    serials: Vec<u64>,
}

async fn inventory(Json(inventory): Json<Inventory>) -> Json<Inventory> {
    Json(inventory)
}

#[tokio::test]
async fn validates_each_value_of_a_map_and_each_item_of_a_set() -> TestResult {
    let client = TestClient::start(App::new().post("/inventory", inventory)?).await?;

    let stored = client
        .post("/inventory")
        .header("content-type", "application/json")
        .body(r#"{"counts": {"bolts": 12, "nuts": 3}, "labels": ["steel", "steel"], "serials": [18446744073709551615]}"#)
        .send()
        .await?;
    let invalid = client
        .post("/inventory")
        .header("content-type", "application/json")
        .body(r#"{"counts": {"bolts": -1}, "labels": "steel"}"#)
        .send()
        .await?;

    assert_eq!(
        stored.json::<Value>()?,
        json!({"counts": {"bolts": 12, "nuts": 3}, "labels": ["steel"], "serials": [u64::MAX]})
    );
    let detail = invalid.json::<Value>()?["detail"].clone();
    assert_eq!(
        (&detail[0]["type"], &detail[0]["loc"]),
        (
            &json!("greater_than_equal"),
            &json!(["body", "counts", "bolts"])
        )
    );
    assert_eq!(
        (&detail[1]["type"], &detail[1]["msg"]),
        (&json!("set_type"), &json!("Input should be a valid set"))
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_enums_widths_maps_and_sets_as_pydantic_does() -> TestResult {
    let app = App::new()
        .get("/models/{model_name}", get_model)?
        .post("/inventory", inventory)?;
    let client = TestClient::start(with_docs(app)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let schemas = &document["components"]["schemas"];
    assert_eq!(
        schemas["ModelName"],
        json!({"enum": ["alexnet", "resnet", "lenet-5"], "title": "ModelName", "type": "string"})
    );
    assert_eq!(
        document["paths"]["/models/{model_name}"]["get"]["parameters"][0]["schema"],
        json!({"$ref": "#/components/schemas/ModelName"})
    );
    assert_eq!(
        schemas["Inventory"]["properties"],
        json!({
            "counts": {
                "additionalProperties": {"maximum": 4_294_967_295_u32, "minimum": 0, "type": "integer"},
                "title": "Counts",
                "type": "object"
            },
            "labels": {
                "items": {"type": "string"},
                "title": "Labels",
                "type": "array",
                "uniqueItems": true
            },
            "serials": {
                "default": [],
                "items": {"maximum": u64::MAX, "minimum": 0, "type": "integer"},
                "title": "Serials",
                "type": "array"
            }
        })
    );
    client.stop().await;
    Ok(())
}
