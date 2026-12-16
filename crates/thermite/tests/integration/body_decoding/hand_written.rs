use std::collections::HashMap;
use std::fmt;

use serde::de::{self, Deserializer, IgnoredAny, Visitor};
use serde::{Deserialize, Serialize};
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Bytes, Field, Json, Model, Schema, StatusCode, TestClient, ToSchema, UnknownFields,
};

use super::Validated;
use crate::support::TestResult;

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Counts(HashMap<String, i64>);

impl ToSchema for Counts {
    fn schema() -> Schema {
        Schema::model("Counts", [Field::new("x", Schema::integer())])
            .unknown_fields(UnknownFields::DecoderForbids)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Big(u64);

impl ToSchema for Big {
    fn schema() -> Schema {
        Schema::integer()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Small(i64);

impl ToSchema for Small {
    fn schema() -> Schema {
        u8::schema()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Name(String);

impl ToSchema for Name {
    fn schema() -> Schema {
        Schema::enumeration("Colour", ["Red"])
    }
}

#[derive(Serialize, Deserialize)]
enum Shade {
    Red,
    Blue,
}

impl ToSchema for Shade {
    fn schema() -> Schema {
        Schema::enumeration("Shade", ["Red"])
    }
}

#[derive(Serialize)]
struct Skip {
    y: i64,
}

impl<'de> Deserialize<'de> for Skip {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Members {
            #[allow(dead_code)] // read only so that its value is skipped
            x: IgnoredAny,
            y: i64,
        }

        Members::deserialize(deserializer).map(|members| Self { y: members.y })
    }
}

impl ToSchema for Skip {
    fn schema() -> Schema {
        Schema::model(
            "Skip",
            [
                Field::new("x", Schema::integer()),
                Field::new("y", Schema::integer()),
            ],
        )
        .unknown_fields(UnknownFields::DecoderForbids)
    }
}

// any value, read by skipping it
#[derive(Serialize)]
struct Anything;

impl<'de> Deserialize<'de> for Anything {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        IgnoredAny::deserialize(deserializer).map(|_| Self)
    }
}

impl ToSchema for Anything {
    fn schema() -> Schema {
        Schema::any()
    }
}

// text read as the bytes serde_json hands over without checking them
#[derive(Serialize)]
struct Raw(String);

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawVisitor;

        impl Visitor<'_> for RawVisitor {
            type Value = Raw;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("bytes")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Raw, E> {
                Ok(Raw(String::from_utf8_lossy(bytes).into_owned()))
            }

            // how a validated body, already a `Value`, hands its text over
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Raw, E> {
                Ok(Raw(text.to_owned()))
            }
        }

        deserializer.deserialize_bytes(RawVisitor)
    }
}

impl ToSchema for Raw {
    fn schema() -> Schema {
        Schema::string()
    }
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Node {
    value: i64,
    children: Vec<Node>,
}

// an enum whose schema is any value, so nothing but validation's own reading checks its content
#[derive(Serialize, Deserialize)]
enum Loose {
    Pair(HashMap<String, i64>),
}

impl ToSchema for Loose {
    fn schema() -> Schema {
        Schema::any()
    }
}

macro_rules! both_routes {
    ($app:expr, $path:literal, $type:ty) => {
        $app.post(
            concat!("/decoded", $path),
            |Json(value): Json<$type>| async move { Json(value) },
        )?
        .post(
            concat!("/validated", $path),
            |Validated(value): Validated<$type>| async move { Json(value) },
        )?
    };
}

fn nested(depth: usize) -> String {
    (1..depth).fold(r#"{"value": 0, "children": []}"#.to_owned(), |inner, _| {
        format!(r#"{{"value": 0, "children": [{inner}]}}"#)
    })
}

#[tokio::test]
async fn a_decoded_body_answers_as_validation_does_for_hand_written_models() -> TestResult {
    let app = App::new();
    let app = both_routes!(app, "/counts", Counts);
    let app = both_routes!(app, "/big", Big);
    let app = both_routes!(app, "/small", Small);
    let app = both_routes!(app, "/name", Name);
    let app = both_routes!(app, "/shade", Shade);
    let app = both_routes!(app, "/skip", Skip);
    let app = both_routes!(app, "/anything", Anything);
    let app = both_routes!(app, "/raw", Raw);
    let app = both_routes!(app, "/node", Node);
    let app = both_routes!(app, "/loose", Loose);
    let client = TestClient::start(app).await?;
    let cases: Vec<(&str, Bytes)> = vec![
        ("/counts", Bytes::from_static(b"{}")),
        ("/counts", Bytes::from_static(br#"{"x": 1, "x": 2}"#)),
        ("/counts", Bytes::from_static(br#"{"x": 1}"#)),
        ("/big", Bytes::from_static(b"9223372036854775808")),
        ("/big", Bytes::from_static(b"9223372036854775807")),
        ("/small", Bytes::from_static(b"256")),
        ("/small", Bytes::from_static(b"-1")),
        ("/small", Bytes::from_static(b"255")),
        ("/name", Bytes::from_static(br#""Blue""#)),
        ("/name", Bytes::from_static(br#""Red""#)),
        ("/shade", Bytes::from_static(br#""Blue""#)),
        ("/shade", Bytes::from_static(br#""Red""#)),
        ("/skip", Bytes::from_static(br#"{"x": "text", "y": 1}"#)),
        (
            "/skip",
            Bytes::from_static(br#"{"x": [[{"a": 1}]], "y": 1}"#),
        ),
        ("/skip", Bytes::from_static(b"{\"x\": \"\xff\", \"y\": 1}")),
        ("/skip", Bytes::from_static(br#"{"x": 2, "y": 1}"#)),
        ("/anything", Bytes::from_static(br#"{"a": 1, "a": 2}"#)),
        ("/anything", Bytes::from_static(b"[\"\xff\"]")),
        ("/anything", Bytes::from_static(b"[\"a\x01b\"]")),
        (
            "/anything",
            Bytes::from_static(br#"{"a": [1, {"b": null}]}"#),
        ),
        ("/raw", Bytes::from_static(b"\"a\x01b\"")),
        ("/raw", Bytes::from_static(br#""\ud800""#)),
        ("/raw", Bytes::from_static(b"\"\xff\"")),
        ("/raw", Bytes::from_static(br#""text""#)),
        (
            "/node",
            Bytes::from_static(br#"{"value": 1, "children": [], "value": 2}"#),
        ),
        (
            "/loose",
            Bytes::from_static(br#"{"Pair": {"a": 1, "a": 2}}"#),
        ),
        ("/loose", Bytes::from_static(br#"{"Pair": {"a": 1}}"#)),
        ("/node", Bytes::from(nested(63))),
        ("/node", Bytes::from(nested(64))),
        ("/node", Bytes::from(nested(65))),
    ];

    let mut mismatches = Vec::new();
    for (path, body) in cases {
        let mut answers = Vec::new();
        for route in ["decoded", "validated"] {
            let response = client
                .post(format!("/{route}{path}"))
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone())
                .send()
                .await?;
            answers.push((response.status(), response.body().clone()));
        }
        assert_ne!(answers[1].0, StatusCode::INTERNAL_SERVER_ERROR, "{body:?}");
        if answers[0] != answers[1] {
            mismatches.push(format!(
                "{path} {body:?}: decoded {}, validated {}",
                answers[0].0, answers[1].0
            ));
        }
    }
    client.stop().await;
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    Ok(())
}

#[cfg(feature = "chrono")]
#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Dated {
    day: chrono::NaiveDate,
    hour: chrono::NaiveTime,
    at: chrono::DateTime<chrono::FixedOffset>,
    local: chrono::NaiveDateTime,
}

#[cfg(feature = "chrono")]
#[tokio::test]
async fn a_decoded_body_reads_dates_and_times_as_validation_does() -> TestResult {
    let app = both_routes!(App::new(), "/dated", Dated);
    let client = TestClient::start(app).await?;
    let valid = (
        "2026-12-04",
        "10:20:30.5",
        "2026-12-04T10:20:30+02:00",
        "2026-12-04T10:20:30",
    );
    let mut bodies = vec![valid];
    bodies.extend([
        ("2026-13-04", valid.1, valid.2, valid.3),
        ("2026-12-4", valid.1, valid.2, valid.3),
        (valid.0, "10:20:30Z", valid.2, valid.3),
        (valid.0, "10:20:60", valid.2, valid.3),
        (valid.0, "24:00:00", valid.2, valid.3),
        (valid.0, valid.1, "2026-12-04T10:20:30", valid.3),
        (valid.0, valid.1, "2026-12-04 10:20:30Z", valid.3),
        (valid.0, valid.1, "2026-12-04t10:20:30z", valid.3),
        (valid.0, valid.1, valid.2, "2026-12-04T10:20:30Z"),
        (valid.0, valid.1, valid.2, "2026-12-04T10:20"),
    ]);

    for (day, hour, at, local) in bodies {
        let body = serde_json::json!({"day": day, "hour": hour, "at": at, "local": local});
        let mut answers = Vec::new();
        for route in ["decoded", "validated"] {
            let response = client
                .post(format!("/{route}/dated"))
                .json(&body)
                .send()
                .await?;
            answers.push((response.status(), response.body().clone()));
        }
        assert_ne!(answers[1].0, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(answers[0], answers[1], "{body}");
    }
    client.stop().await;
    Ok(())
}

#[cfg(feature = "time")]
#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct TimeDated {
    day: time::Date,
    #[serde(with = "time::serde::rfc3339")]
    at: time::OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    until: Option<time::OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    #[model(default = "2032-01-01T00:00:00Z")]
    remind: Option<time::OffsetDateTime>,
}

#[cfg(feature = "time")]
#[tokio::test]
async fn a_decoded_body_reads_time_dates_as_validation_does() -> TestResult {
    let app = both_routes!(App::new(), "/time-dated", TimeDated);
    let client = TestClient::start(app).await?;
    let valid = serde_json::json!({
        "day": "2026-12-04",
        "at": "2026-12-04T10:20:30+02:00",
        "until": "2026-12-04T10:20:30.25Z"
    });
    let changes = [
        ("day", serde_json::json!("2026-13-04")),
        ("day", serde_json::json!("2026-12-4")),
        ("day", serde_json::json!("-0001-01-01")),
        ("day", serde_json::json!("+2026-12-04")),
        ("at", serde_json::json!("2026-12-04T10:20:30")),
        ("at", serde_json::json!("2026-12-04 10:20:30Z")),
        ("at", serde_json::json!("2026-12-04t10:20:30z")),
        ("at", serde_json::json!("2026-12-04T10:20:30.25+00:00")),
        ("at", serde_json::json!("2026-12-04T10:20:30.1234567Z")),
        ("at", serde_json::json!("2026-12-04T10:20:30-00:00")),
        ("at", serde_json::json!("2026-06-30T23:59:60Z")),
        ("at", serde_json::json!("9999-12-31T23:59:59.999999-23:59")),
        ("at", serde_json::json!("0000-01-01T00:00:00+23:59")),
        ("until", serde_json::Value::Null),
        ("until", serde_json::json!("2026-12-04T10:20:30")),
        ("remind", serde_json::Value::Null),
        ("remind", serde_json::json!("2026-12-04t10:20:30.5z")),
    ];
    let mut bodies = vec![valid.clone()];
    let mut without_until = valid.clone();
    if let Some(members) = without_until.as_object_mut() {
        members.remove("until");
    }
    bodies.push(without_until);
    for (field, value) in changes {
        let mut body = valid.clone();
        body[field] = value;
        bodies.push(body);
    }

    for body in bodies {
        let mut answers = Vec::new();
        for route in ["decoded", "validated"] {
            let response = client
                .post(format!("/{route}/time-dated"))
                .json(&body)
                .send()
                .await?;
            answers.push((response.status(), response.body().clone()));
        }
        assert_ne!(answers[0].0, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_ne!(answers[1].0, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(answers[0], answers[1], "{body}");
    }
    client.stop().await;
    Ok(())
}
