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

#[derive(Debug, PartialEq, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Tag {
    label: String,
}

async fn find_tag(Path(path): Path<TagPath>) -> Json<Option<Tag>> {
    Json((path.id == 1).then(|| Tag {
        label: "hot".to_owned(),
    }))
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct TagPath {
    id: u32,
}

async fn replace_tag(Json(tag): Json<Option<Tag>>) -> Json<Option<Tag>> {
    Json(tag)
}

async fn stock() -> Json<BTreeMap<String, u8>> {
    Json(BTreeMap::from([("bolts".to_owned(), 255)]))
}

async fn ratings() -> Json<Vec<Option<i16>>> {
    Json(vec![Some(-3), None])
}

async fn largest() -> Json<u64> {
    Json(u64::MAX)
}

fn outputs() -> Result<App, thermite::RouteError> {
    App::new()
        .get("/tags/{id}", find_tag)?
        .put("/tags", replace_tag)?
        .get("/stock", stock)?
        .get("/ratings", ratings)?
        .get("/largest", largest)
}

#[tokio::test]
async fn answers_an_option_as_null_or_its_value() -> TestResult {
    let client = TestClient::start(outputs()?).await?;

    let found = client.get("/tags/1").send().await?;
    let missing = client.get("/tags/2").send().await?;
    let stock = client.get("/stock").send().await?;
    let ratings = client.get("/ratings").send().await?;
    let largest = client.get("/largest").send().await?;

    assert_eq!(found.text()?, r#"{"label":"hot"}"#);
    assert_eq!(missing.status(), StatusCode::OK);
    assert_eq!(missing.text()?, "null");
    assert_eq!(stock.text()?, r#"{"bolts":255}"#);
    assert_eq!(ratings.text()?, "[-3,null]");
    assert_eq!(largest.text()?, u64::MAX.to_string());
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reads_a_null_body_as_none_where_the_body_is_an_option() -> TestResult {
    let client = TestClient::start(outputs()?).await?;
    let put = |body: &'static str| {
        client
            .put("/tags")
            .header("content-type", "application/json")
            .body(body)
            .send()
    };

    let none = put("null").await?;
    let some = put(r#"{"label": "cold"}"#).await?;
    let invalid = put(r#"{"label": 1}"#).await?;
    let missing = client.put("/tags").send().await?;

    assert_eq!(none.text()?, "null");
    assert_eq!(
        some.json::<Option<Tag>>()?.map(|tag| tag.label),
        Some("cold".to_owned())
    );
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        invalid.json::<Value>()?["detail"],
        json!([{
            "type": "string_type",
            "loc": ["body", "label"],
            "msg": "Input should be a valid string",
            "input": 1
        }])
    );
    assert_eq!(missing.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(missing.json::<Value>()?["detail"][0]["type"], "missing");
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_options_maps_and_widths_as_outputs() -> TestResult {
    let client = TestClient::start(with_docs(outputs()?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let output = |path: &str, method: &str| {
        document["paths"][path][method]["responses"]["200"]["content"]["application/json"]["schema"]
            .clone()
    };
    let nullable_tag = json!({"anyOf": [{"$ref": "#/components/schemas/Tag"}, {"type": "null"}]});
    assert_eq!(output("/tags/{id}", "get"), nullable_tag);
    assert_eq!(output("/tags", "put"), nullable_tag);
    assert_eq!(
        document["paths"]["/tags"]["put"]["requestBody"]["content"]["application/json"]["schema"],
        nullable_tag
    );
    assert_eq!(
        output("/stock", "get"),
        json!({
            "additionalProperties": {"maximum": 255, "minimum": 0, "type": "integer"},
            "type": "object"
        })
    );
    assert_eq!(
        output("/ratings", "get"),
        json!({
            "items": {
                "anyOf": [
                    {"maximum": 32_767, "minimum": -32_768, "type": "integer"},
                    {"type": "null"}
                ]
            },
            "type": "array"
        })
    );
    assert_eq!(
        output("/largest", "get"),
        json!({"maximum": u64::MAX, "minimum": 0, "type": "integer"})
    );
    client.stop().await;
    Ok(())
}

type MaybeLabel = Option<String>;

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Aliased {
    label: MaybeLabel,
}

// the derive knows an `Option` field only by its name, so an alias is a required field that may be null
#[test]
fn an_aliased_option_field_is_required_and_nullable() {
    assert_eq!(
        <Aliased as thermite::Model>::fields(),
        [thermite::Field::new(
            "label",
            Schema::nullable(Schema::string())
        )]
    );
    assert_eq!(
        serde_json::to_value(Aliased { label: None }).ok(),
        Some(json!({"label": null}))
    );
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct DecodedLabel {
    #[model(default = "x")]
    label: MaybeLabel,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct ValidatedLabel {
    #[model(default = "x")]
    label: MaybeLabel,
}

async fn decoded_label(Json(body): Json<DecodedLabel>) -> String {
    format!("{:?}", body.label)
}

async fn validated_label(Json(body): Json<ValidatedLabel>) -> String {
    format!("{:?}", body.label)
}

#[tokio::test]
async fn a_missing_aliased_option_field_takes_its_default_whether_decoded_or_validated()
-> TestResult {
    let app = App::new()
        .post("/decoded", decoded_label)?
        .post("/validated", validated_label)?;
    let client = TestClient::start(app).await?;
    let post = |path: &'static str, body: &'static str| {
        client
            .post(path)
            .header("content-type", "application/json")
            .body(body)
            .send()
    };

    for path in ["/decoded", "/validated"] {
        assert_eq!(post(path, "{}").await?.text()?, r#"Some("x")"#, "{path}");
        assert_eq!(
            post(path, r#"{"label": null}"#).await?.text()?,
            "None",
            "{path}"
        );
    }
    client.stop().await;
    Ok(())
}
