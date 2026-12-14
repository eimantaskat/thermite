use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, ready};
use std::marker::PhantomData;

use proptest::prelude::*;
use proptest::strategy::BoxedStrategy;
use proptest::test_runner::{Config, TestRunner};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Arguments, Bytes, FromRequest, Json, Model, Request, Response, RouteDescription,
    StatusCode, TestClient, ToSchema,
};
use thermite_core::{BodyDecoder, Schema, deserialize_checked};
use tokio::runtime::Builder;

use crate::support::{TestResult, decoders_run};

mod hand_written;

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Owner {
    name: String,
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    price: f64,
    quantity: i64,
    active: bool,
    tags: Vec<String>,
    note: Option<String>,
    #[model(default = 1)]
    count: i64,
    owner: Owner,
    extra: Value,
}

// a model whose clean bodies serde reads as they are, with no unknown key and its default given, so the decoder-only route reaches the decoder; its optional owner also takes an array for a struct
#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Plain {
    name: String,
    price: f64,
    quantity: i64,
    active: bool,
    tags: Vec<String>,
    note: Option<String>,
    #[model(default = 1)]
    count: i64,
    owner: Option<Owner>,
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Bounded {
    #[model(min_length = 1, max_length = 3)]
    name: String,
    #[model(gt = 0, le = 10)]
    price: f64,
    #[model(ge = 0, lt = 9, multiple_of = 3)]
    quantity: i64,
    #[model(min_length = 1, max_length = 2)]
    tags: Vec<String>,
    #[model(max_length = 1)]
    labels: BTreeMap<String, i64>,
    #[model(min_length = 1, max_length = 2)]
    sizes: BTreeSet<i64>,
    #[model(max_length = 2)]
    note: Option<String>,
}

// the body as the core validated it, the only path `Json` had before it decoded bodies itself
struct Validated<T>(T);

impl<T: ToSchema + DeserializeOwned + Send> FromRequest for Validated<T> {
    type Rejection = Response;

    fn describe(description: RouteDescription) -> RouteDescription {
        description.body(T::schema())
    }

    fn from_request(
        _: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        let body = arguments.body().unwrap_or(&Value::Null);
        ready(
            T::deserialize(body)
                .map(Self)
                .map_err(|_| internal_server_error()),
        )
    }
}

fn internal_server_error() -> Response {
    let mut response = Response::default();
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
}

// the body only as the decoder read it, answering 500 when it gave the body to validation
struct DecodedOnly<T>(T);

struct Checked<T>(PhantomData<fn() -> T>);

impl<T: DeserializeOwned + Send + 'static> BodyDecoder for Checked<T> {
    fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
        let decoded: T = deserialize_checked(schema, body)?;
        Some(Box::new(decoded))
    }

    fn checks_schema(&self) -> bool {
        true
    }
}

impl<T: ToSchema + DeserializeOwned + Send + 'static> FromRequest for DecodedOnly<T> {
    type Rejection = Response;

    fn describe(description: RouteDescription) -> RouteDescription {
        description.body_with_decoder(T::schema(), Checked::<T>(PhantomData))
    }

    fn from_request(
        _: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        let decoded = arguments
            .take_decoded_body()
            .and_then(|decoded| decoded.downcast::<T>().ok());
        ready(
            decoded
                .map(|decoded| Self(*decoded))
                .ok_or_else(internal_server_error),
        )
    }
}

fn app() -> Result<App, thermite::RouteError> {
    App::new()
        .post("/decoded", |Json(items): Json<Vec<Item>>| async move {
            Json(items)
        })?
        .post(
            "/validated",
            |Validated(items): Validated<Vec<Item>>| async move { Json(items) },
        )?
        .post(
            "/decoded/plain",
            |Json(items): Json<Vec<Plain>>| async move { Json(items) },
        )?
        .post(
            "/validated/plain",
            |Validated(items): Validated<Vec<Plain>>| async move { Json(items) },
        )?
        .post(
            "/decoder-only/plain",
            |DecodedOnly(items): DecodedOnly<Vec<Plain>>| async move { Json(items) },
        )?
        .post(
            "/decoded/bounded",
            |Json(items): Json<Vec<Bounded>>| async move { Json(items) },
        )?
        .post(
            "/validated/bounded",
            |Validated(items): Validated<Vec<Bounded>>| async move { Json(items) },
        )?
        .post(
            "/decoder-only/bounded",
            |DecodedOnly(items): DecodedOnly<Vec<Bounded>>| async move { Json(items) },
        )
}

// a field picks one of its values or, when it may, is left out
fn field(values: &[Value], may_be_missing: bool) -> BoxedStrategy<Option<Value>> {
    let value = proptest::sample::select(values.to_vec()).prop_map(Some);
    if may_be_missing {
        prop_oneof![4 => value, 1 => Just(None)].boxed()
    } else {
        value.boxed()
    }
}

// a clean item is valid as it is, so serde decodes it; any other mixes in values of another type, invalid ones and gaps
fn item(clean: bool) -> impl Strategy<Value = Value> {
    let pick = |valid: Vec<Value>, others: Vec<Value>, optional: bool| {
        let values = if clean {
            valid
        } else {
            [valid, others].concat()
        };
        field(&values, optional || !clean)
    };
    let fields = (
        pick(
            vec![json!("anvil"), json!("")],
            vec![json!(5), json!(null), json!(["a"])],
            false,
        ),
        pick(
            vec![json!(9.5), json!(3)],
            vec![json!("2.5"), json!("x"), json!(true), json!(null)],
            false,
        ),
        pick(
            vec![json!(4), json!(-1)],
            vec![
                json!(4.0),
                json!(4.5),
                json!("7"),
                json!("x"),
                json!(9_223_372_036_854_775_808_u64),
            ],
            false,
        ),
        pick(
            vec![json!(true), json!(false)],
            vec![json!("true"), json!(1), json!("yes"), json!(2)],
            false,
        ),
        pick(
            vec![json!(["a", "b"]), json!([])],
            vec![json!("a"), json!([1]), json!(null)],
            false,
        ),
        pick(vec![json!("note"), json!(null)], vec![json!(3)], true),
        pick(
            vec![json!(2)],
            vec![json!("3"), json!(null), json!(1.0)],
            true,
        ),
        pick(
            vec![json!({"name": "ada"}), json!({"name": "ada", "age": 36})],
            vec![json!({}), json!("ada"), json!(null), json!(["ada"])],
            false,
        ),
        pick(
            vec![json!(null), json!({"a": [1]}), json!("text"), json!(1.5)],
            Vec::new(),
            false,
        ),
        pick(vec![json!("unknown"), json!(null)], Vec::new(), true),
    );
    fields.prop_map(
        |(name, price, quantity, active, tags, note, count, owner, extra, unknown)| {
            let names = [
                "name", "price", "quantity", "active", "tags", "note", "count", "owner", "extra",
                "unknown",
            ];
            let values = [
                name, price, quantity, active, tags, note, count, owner, extra, unknown,
            ];
            let object: Map<String, Value> = names
                .into_iter()
                .zip(values)
                .filter_map(|(name, value)| Some((name.to_owned(), value?)))
                .collect();
            Value::Object(object)
        },
    )
}

// a `Plain` valid as it is, with its default given, so that serde decodes it
fn clean_plain() -> impl Strategy<Value = Value> {
    item(true).prop_map(|item| {
        let mut plain = without(&item, &["extra", "unknown"]);
        plain["owner"] = json!({"name": "ada"});
        if plain.get("count").is_none() {
            plain["count"] = json!(2);
        }
        plain
    })
}

// a valid `Plain` sent as the array of its values, or with its owner so, which serde would read into a struct
fn plain_as_array() -> impl Strategy<Value = Value> {
    let names = [
        "name", "price", "quantity", "active", "tags", "note", "count", "owner",
    ];
    clean_plain().prop_flat_map(move |plain| {
        let values: Vec<Value> = names.iter().map(|name| plain[name].clone()).collect();
        let mut owner_as_array = plain.clone();
        owner_as_array["owner"] = json!(["ada"]);
        prop_oneof![Just(Value::Array(values)), Just(owner_as_array)]
    })
}

fn body() -> impl Strategy<Value = Value> {
    prop_oneof![
        4 => proptest::collection::vec(item(true), 1..4).prop_map(Value::Array),
        4 => proptest::collection::vec(item(false), 0..4).prop_map(Value::Array),
        1 => item(true),
        1 => Just(json!(null)),
    ]
}

fn plain_body() -> impl Strategy<Value = Value> {
    let unclean = item(false).prop_map(|item| without(&item, &["extra"]));
    prop_oneof![
        6 => proptest::collection::vec(clean_plain(), 1..4).prop_map(Value::Array),
        3 => proptest::collection::vec(unclean, 0..4).prop_map(Value::Array),
        2 => proptest::collection::vec(plain_as_array(), 1..3).prop_map(Value::Array),
        1 => Just(json!(null)),
    ]
}

// a `Bounded` with each value at, inside or just past its limits, mostly within them
fn bounded() -> impl Strategy<Value = Value> {
    let pick = |within: Vec<Value>, past: Vec<Value>| prop_oneof![9 => proptest::sample::select(within), 1 => proptest::sample::select(past)];
    (
        pick(
            vec![
                json!("a"),
                json!("abc"),
                json!("\u{e9}\u{e9}\u{e9}"),
                json!("\u{1f600}\u{1f600}\u{1f600}"),
            ],
            vec![
                json!(""),
                json!("abcd"),
                json!(3),
                json!("\u{1f600}\u{1f600}\u{1f600}\u{1f600}"),
            ],
        ),
        pick(
            vec![json!(10), json!(0.5), json!(10.0)],
            vec![json!(0), json!(-1.5), json!(10.5)],
        ),
        pick(
            vec![json!(0), json!(3), json!(6)],
            vec![
                json!(9),
                json!(4),
                json!(-3),
                json!(3.0),
                json!(9_223_372_036_854_775_808_u64),
            ],
        ),
        pick(
            vec![json!(["a"]), json!(["a", "b"])],
            vec![json!([]), json!(["a", "b", "c"]), json!(["a", 1])],
        ),
        pick(
            vec![json!({}), json!({"a": 1})],
            vec![json!({"a": 1, "b": 2}), json!({"a": "1"})],
        ),
        pick(
            vec![json!([1]), json!([1, 2])],
            vec![json!([]), json!([1, 1, 1]), json!([1, 2, 3])],
        ),
        prop_oneof![
            4 => pick(vec![json!("ab"), json!(null)], vec![json!("abc"), json!(1)]).prop_map(Some),
            1 => Just(None),
        ],
    )
        .prop_map(|(name, price, quantity, tags, labels, sizes, note)| {
            let mut item = json!({
                "name": name,
                "price": price,
                "quantity": quantity,
                "tags": tags,
                "labels": labels,
                "sizes": sizes,
            });
            if let Some(note) = note {
                item["note"] = note;
            }
            item
        })
}

fn bounded_body() -> impl Strategy<Value = Value> {
    proptest::collection::vec(bounded(), 1..3).prop_map(Value::Array)
}

fn without(item: &Value, names: &[&str]) -> Value {
    match item {
        Value::Object(members) => Value::Object(
            members
                .iter()
                .filter(|(name, _)| !names.contains(&name.as_str()))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn a_decoded_body_answers_as_the_validated_one_does() -> TestResult {
    if !decoders_run() {
        return Ok(());
    }
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let client = runtime.block_on(TestClient::start(app()?))?;
    let send = |path: &'static str, body: Bytes| {
        runtime.block_on(async {
            let response = client
                .post(path)
                .header(CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await?;
            Ok::<_, thermite::TestRequestError>((response.status(), response.body().clone()))
        })
    };

    let cases = 512;
    let plain_decoded = std::cell::Cell::new(0);
    let bounded_decoded = std::cell::Cell::new(0);
    let mut runner = TestRunner::new(Config::with_cases(cases));
    runner
        .run(
            &(body(), plain_body(), bounded_body()),
            |(body, plain, bounded)| {
                let failed =
                    |error: thermite::TestRequestError| TestCaseError::fail(error.to_string());
                let body = Bytes::from(body.to_string());
                let plain = Bytes::from(plain.to_string());
                let bounded = Bytes::from(bounded.to_string());
                for (decoding, validating, body) in [
                    ("/decoded", "/validated", &body),
                    ("/decoded/plain", "/validated/plain", &plain),
                    ("/decoded/bounded", "/validated/bounded", &bounded),
                ] {
                    let decoded = send(decoding, body.clone()).map_err(failed)?;
                    let validated = send(validating, body.clone()).map_err(failed)?;
                    prop_assert_ne!(validated.0, StatusCode::INTERNAL_SERVER_ERROR);
                    prop_assert_eq!(decoded, validated);
                }
                for (decoding, validating, body, answered) in [
                    (
                        "/decoder-only/plain",
                        "/validated/plain",
                        plain,
                        &plain_decoded,
                    ),
                    (
                        "/decoder-only/bounded",
                        "/validated/bounded",
                        bounded,
                        &bounded_decoded,
                    ),
                ] {
                    let decoder_only = send(decoding, body.clone()).map_err(failed)?;
                    if decoder_only.0 == StatusCode::OK {
                        let validated = send(validating, body).map_err(failed)?;
                        prop_assert_eq!(decoder_only, validated);
                        answered.set(answered.get() + 1);
                    }
                }
                Ok(())
            },
        )
        .map_err(|error| error.to_string())?;
    // the plain and bounded bodies are mostly clean, so the decoder must have read a good share of them
    for (kind, answered) in [("plain", &plain_decoded), ("bounded", &bounded_decoded)] {
        assert!(
            answered.get() * 4 >= cases,
            "the decoder read {} of {cases} {kind} bodies",
            answered.get()
        );
    }

    // raw bodies serde_json cannot write: a repeated key, refused whether or not the route decodes, and a body cut short
    for body in [
        r#"[{"name": "a", "name": "b", "price": 1, "quantity": 1, "active": true, "tags": [], "owner": {"name": "o"}, "extra": 1}]"#,
        r#"[{"name": "a", "price": 1, "quantity": 1, "active": true, "tags": [], "owner": {"name": "o", "name": 2}, "extra": 1}]"#,
        r#"[{"name": "a""#,
    ] {
        let decoded = send("/decoded", Bytes::from_static(body.as_bytes()))?;
        let validated = send("/validated", Bytes::from_static(body.as_bytes()))?;
        assert_eq!(decoded, validated, "{body}");
    }
    for body in [
        r#"[{"name": "a", "name": "b", "price": 1, "quantity": 1, "active": true, "tags": [], "count": 1}]"#,
        r#"[{"name": "a", "price": 1, "quantity": 1, "active": true, "tags": [], "count": 1, "owner": {"name": "o", "name": 2}}]"#,
        r#"[{"name": "a", "price": 1, "quantity": 1, "active": true, "tags": [], "count": 1, "count": 2}]"#,
        r#"[{"name": "a""#,
    ] {
        let decoded = send("/decoded/plain", Bytes::from_static(body.as_bytes()))?;
        let validated = send("/validated/plain", Bytes::from_static(body.as_bytes()))?;
        assert_eq!(decoded, validated, "{body}");
    }
    runtime.block_on(client.stop());
    Ok(())
}

#[derive(Serialize, Deserialize, Model)]
enum Colour {
    Red,
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paint {
    colour: Colour,
    owner: Option<Owner>,
    sizes: Vec<i64>,
}

async fn decoded_and_validated(
    client: &TestClient,
    path: &str,
    body: &'static str,
) -> Result<[(StatusCode, Value); 2], Box<dyn std::error::Error>> {
    let mut answers = Vec::new();
    for route in ["decoded", "validated"] {
        let response = client
            .post(format!("/{route}{path}"))
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        answers.push((response.status(), response.json::<Value>()?));
    }
    let [decoded, validated] = <[_; 2]>::try_from(answers).map_err(|_| "two answers")?;
    Ok([decoded, validated])
}

#[tokio::test]
async fn a_decoded_body_refuses_the_shapes_serde_accepts_beyond_the_schema() -> TestResult {
    let app = App::new()
        .post("/decoded/owner", |Json(owner): Json<Owner>| async move {
            Json(owner)
        })?
        .post(
            "/validated/owner",
            |Validated(owner): Validated<Owner>| async move { Json(owner) },
        )?
        .post("/decoded/colour", |Json(colour): Json<Colour>| async move {
            Json(colour)
        })?
        .post(
            "/validated/colour",
            |Validated(colour): Validated<Colour>| async move { Json(colour) },
        )?
        .post("/decoded/paint", |Json(paint): Json<Paint>| async move {
            Json(paint)
        })?
        .post(
            "/validated/paint",
            |Validated(paint): Validated<Paint>| async move { Json(paint) },
        )?;
    let client = TestClient::start(app).await?;

    for (path, body) in [
        ("/owner", r#"["ada"]"#),
        ("/colour", r#"{"Red": null}"#),
        ("/colour", r#"{"Red": []}"#),
        ("/paint", r#"{"colour": {"Red": null}, "sizes": []}"#),
        (
            "/paint",
            r#"{"colour": "Red", "owner": ["ada"], "sizes": []}"#,
        ),
        ("/paint", r#"["Red", null, []]"#),
        ("/paint", r#"{"colour": "Red", "sizes": [true]}"#),
        ("/paint", r#"{"colour": "Red", "sizes": {"0": 1}}"#),
        ("/owner", r#"{"name": 1}"#),
    ] {
        let [decoded, validated] = decoded_and_validated(&client, path, body).await?;
        assert_eq!(validated.0, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(decoded, validated, "{body}");
    }
    for (path, body) in [
        ("/owner", r#"{"name": "ada"}"#),
        ("/colour", r#""Red""#),
        (
            "/paint",
            r#"{"colour": "Red", "owner": null, "sizes": [1]}"#,
        ),
        (
            "/paint",
            r#"{"colour": "Red", "owner": {"name": "ada"}, "sizes": []}"#,
        ),
    ] {
        let [decoded, validated] = decoded_and_validated(&client, path, body).await?;
        assert_eq!(validated.0, StatusCode::OK, "{body}");
        assert_eq!(decoded, validated, "{body}");
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reads_json_nested_127_deep_and_refuses_one_deeper() -> TestResult {
    let app = App::new().post("/any", |Json(value): Json<Value>| async move {
        value.is_array().to_string()
    })?;
    let client = TestClient::start(app).await?;
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));

    let deepest = client
        .post("/any")
        .header(CONTENT_TYPE, "application/json")
        .body(nested(127))
        .send()
        .await?;
    let too_deep = client
        .post("/any")
        .header(CONTENT_TYPE, "application/json")
        .body(nested(128))
        .send()
        .await?;

    assert_eq!(deepest.text()?, "true");
    assert_eq!(too_deep.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        too_deep.json::<Value>()?["detail"][0]["type"],
        "json_invalid"
    );
    client.stop().await;
    Ok(())
}
