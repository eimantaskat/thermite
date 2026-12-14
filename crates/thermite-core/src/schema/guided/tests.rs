use std::collections::HashMap;
use std::fmt;

use serde::Deserialize;
use serde::de::value::{self, MapDeserializer};
use serde::de::{self, DeserializeOwned, Deserializer, IgnoredAny, Visitor};
use serde_json::{Value, json};

use crate::decoder::deserialize_checked;
use crate::parse::builds_numbers;
use crate::schema::{Field, Schema};

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
    x: i64,
    label: Option<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
enum Colour {
    Red,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Id(i64);

#[derive(Debug, PartialEq, Deserialize)]
struct Unit;

#[derive(Debug, PartialEq, Deserialize)]
struct Pair(i64, i64);

// bytes as serde_json gives them for a string, which no std type asks for
#[derive(Debug, PartialEq)]
struct Raw(Vec<u8>);

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawVisitor;

        impl Visitor<'_> for RawVisitor {
            type Value = Raw;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("bytes")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Raw, E> {
                Ok(Raw(bytes.to_vec()))
            }
        }

        deserializer.deserialize_bytes(RawVisitor)
    }
}

// whether the type was told it reads a format meant for people, as serde_json is
#[derive(Debug, PartialEq)]
struct Readable(bool);

impl<'de> Deserialize<'de> for Readable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let readable = deserializer.is_human_readable();
        IgnoredAny::deserialize(deserializer).map(|_| Self(readable))
    }
}

// bytes asked for as an owned buffer
#[derive(Debug, PartialEq)]
struct RawBuffer(Vec<u8>);

impl<'de> Deserialize<'de> for RawBuffer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BufferVisitor;

        impl Visitor<'_> for BufferVisitor {
            type Value = RawBuffer;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a byte buffer")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<RawBuffer, E> {
                Ok(RawBuffer(bytes.to_vec()))
            }
        }

        deserializer.deserialize_byte_buf(BufferVisitor)
    }
}

// a map read value first, which no derived type does
struct ValueFirst;

impl<'de> Deserialize<'de> for ValueFirst {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueFirstVisitor;

        impl<'de> Visitor<'de> for ValueFirstVisitor {
            type Value = ValueFirst;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<ValueFirst, A::Error> {
                map.next_value::<IgnoredAny>().map(|_| ValueFirst)
            }
        }

        deserializer.deserialize_map(ValueFirstVisitor)
    }
}

fn point() -> Schema {
    Schema::model(
        "Point",
        [
            Field::new("x", Schema::integer()),
            Field::new("label", Schema::string()).optional(),
        ],
    )
}

fn reads<T: DeserializeOwned>(schema: &Schema, body: &str) -> Option<T> {
    deserialize_checked(schema, body.as_bytes())
}

// serde_json's reader of a stream copies every string, which a slice reader hands over borrowed
fn reads_copied<T: DeserializeOwned>(schema: &Schema, body: &str) -> Option<T> {
    let mut deserializer = serde_json::Deserializer::from_reader(body.as_bytes());
    T::deserialize(schema.guide(&mut deserializer)).ok()
}

fn shape_allowed(schema: &Schema, body: &str) -> bool {
    reads::<Value>(schema, body).is_some()
}

// serde_json's `arbitrary_precision` hands a float to the guide as a map, which it leaves to validation
fn guide_allows(allowed: bool, body: &str) -> bool {
    let float = body.parse::<f64>().is_ok() && body.contains(['.', 'e', 'E']);
    allowed && (builds_numbers() || !float)
}

#[test]
fn refuses_an_array_for_an_object() {
    let expected = Point { x: 1, label: None };

    assert_eq!(reads::<Point>(&point(), r#"{"x": 1}"#), Some(expected));
    assert_eq!(reads::<Point>(&point(), "[1, null]"), None);
    assert_eq!(reads::<Point>(&point(), r#"{"x": [1]}"#), None);
}

#[test]
fn reads_a_unit_variant_only_from_its_name() {
    let colour = Schema::enumeration("Colour", ["Red"]);

    assert_eq!(reads::<Colour>(&colour, r#""Red""#), Some(Colour::Red));
    assert_eq!(reads::<Colour>(&colour, r#""R\u0065d""#), Some(Colour::Red));
    assert_eq!(reads::<Colour>(&colour, r#""Blue""#), None);
    assert_eq!(reads::<Colour>(&colour, r#"{"Red": null}"#), None);
    assert_eq!(reads::<Colour>(&colour, "1"), None);
    assert_eq!(reads::<Colour>(&Schema::integer(), r#""Red""#), None);
    // under any value, its content would be read unguided, so validation reads it
    assert_eq!(reads::<Colour>(&Schema::any(), r#""Red""#), None);
    assert_eq!(
        reads_copied::<Colour>(&colour, r#""Red""#),
        Some(Colour::Red)
    );
}

#[test]
fn refuses_a_key_the_object_does_not_declare() {
    let read = |body: &str| reads::<HashMap<String, Value>>(&point(), body);

    assert!(read(r#"{"x": 1, "label": "a"}"#).is_some());
    assert!(read(r#"{"\u0078": 1}"#).is_some());
    assert!(read(r#"{"y": 1}"#).is_none());
    assert_eq!(
        reads_copied::<Point>(&point(), r#"{"x": 1}"#),
        Some(Point { x: 1, label: None })
    );
    assert!(reads_copied::<Point>(&point(), r#"{"y": 1}"#).is_none());
}

#[test]
fn refuses_a_key_that_is_not_text() {
    let members = MapDeserializer::<_, value::Error>::new([(1, 2)].into_iter());

    let read = HashMap::<i64, i64>::deserialize(point().guide(members));

    assert!(read.is_err());
}

#[test]
fn allows_null_only_for_an_optional_field_or_any_value() {
    assert!(shape_allowed(&point(), r#"{"x": 1, "label": null}"#));
    assert!(!shape_allowed(&point(), r#"{"x": null}"#));
    assert!(!shape_allowed(&Schema::integer(), "null"));
    assert!(shape_allowed(&Schema::any(), "null"));
    assert_eq!(
        reads::<Point>(&point(), r#"{"x": 1, "label": "a"}"#),
        Some(Point {
            x: 1,
            label: Some("a".to_owned())
        })
    );
}

// serde would read the missing `Option` as None, so validation fills in the default instead
#[test]
fn leaves_a_missing_nullable_field_with_a_default_to_validation() {
    let labelled = |default: Value| {
        Schema::model(
            "Point",
            [
                Field::new("x", Schema::integer()),
                Field::new("label", Schema::string())
                    .optional()
                    .with_default(default),
            ],
        )
    };
    let read = |schema: &Schema, body: &str| reads::<Point>(schema, body);

    assert_eq!(read(&labelled(json!("origin")), r#"{"x": 1}"#), None);
    assert_eq!(
        read(&labelled(json!("origin")), r#"{"x": 1, "label": null}"#),
        Some(Point { x: 1, label: None })
    );
    assert_eq!(
        read(&labelled(Value::Null), r#"{"x": 1}"#),
        Some(Point { x: 1, label: None })
    );
}

// a missing field with a plain default is left to the type, which may have a default of its own
#[test]
fn leaves_a_missing_field_with_a_plain_default_to_the_type() {
    let schema = Schema::object([
        Field::new("x", Schema::integer()),
        Field::new("label", Schema::string()).with_default("origin"),
    ]);

    let read = reads::<HashMap<String, Value>>(&schema, r#"{"x": 1}"#);

    assert_eq!(read, Some(HashMap::from([("x".to_owned(), json!(1))])));
}

#[test]
fn allows_each_scalar_only_the_shapes_of_its_kind() {
    let cases = [
        (Schema::string(), r#""a""#, true),
        (Schema::string(), "1", false),
        (Schema::uuid(), "1", false),
        (Schema::date(), "true", false),
        (Schema::integer(), "-1", true),
        (Schema::integer(), "1", true),
        (Schema::integer(), "1.5", false),
        (Schema::integer(), r#""1""#, false),
        (Schema::number(), "1", true),
        (Schema::number(), "1.5", true),
        (Schema::number(), "true", false),
        (Schema::boolean(), "true", true),
        (Schema::boolean(), "1", false),
        (Schema::file(), r#""a""#, false),
        (Schema::file(), "[]", false),
        (Schema::any(), r#"{"a": [1, "b", null]}"#, true),
    ];
    for (schema, body, allowed) in cases {
        assert_eq!(
            shape_allowed(&schema, body),
            guide_allows(allowed, body),
            "{schema:?} {body}"
        );
    }
}

#[test]
fn guides_the_items_of_lists_and_sets_and_the_values_of_maps() {
    let list = Schema::array(Schema::integer());
    let set = Schema::set(Schema::string());
    let map = Schema::map(Schema::integer());

    assert!(shape_allowed(&list, "[1, 2]"));
    assert!(!shape_allowed(&list, r#"[1, "2"]"#));
    assert!(!shape_allowed(&list, r#"{"0": 1}"#));
    assert!(shape_allowed(&set, r#"["a"]"#));
    assert!(!shape_allowed(&set, "[null]"));
    assert!(shape_allowed(&map, r#"{"a": 1}"#));
    assert!(!shape_allowed(&map, r#"{"a": "1"}"#));
    assert!(!shape_allowed(&map, "[1]"));
    assert_eq!(
        reads::<Vec<i64>>(&list, "[1, 2]").map(|items| items.len()),
        Some(2)
    );
    assert_eq!(
        reads::<HashMap<String, i64>>(&map, r#"{"a": 1}"#).map(|values| values["a"]),
        Some(1)
    );
}

#[test]
fn follows_a_reference_to_the_model_it_repeats() {
    let node = Schema::model(
        "Node",
        [
            Field::new("value", Schema::integer()),
            Field::new("children", Schema::array(Schema::reference("Node"))),
        ],
    );

    assert!(shape_allowed(
        &node,
        r#"{"value": 1, "children": [{"value": 2, "children": []}]}"#
    ));
    assert!(!shape_allowed(
        &node,
        r#"{"value": 1, "children": [{"value": "2", "children": []}]}"#
    ));
    assert!(!shape_allowed(
        &node,
        r#"{"value": 1, "children": [[2, []]]}"#
    ));
    assert!(shape_allowed(&Schema::reference("Missing"), "[true]"));
}

#[test]
fn guides_through_newtypes_and_reads_bytes_as_text() {
    assert_eq!(reads::<Id>(&Schema::integer(), "7"), Some(Id(7)));
    assert_eq!(reads::<Id>(&Schema::integer(), r#""7""#), None);
    assert_eq!(
        reads::<Raw>(&Schema::string(), r#""ab""#),
        Some(Raw(b"ab".to_vec()))
    );
    assert_eq!(
        reads::<Raw>(&Schema::string(), r#""\u0061""#),
        Some(Raw(b"a".to_vec()))
    );
    assert_eq!(
        reads_copied::<Raw>(&Schema::string(), r#""ab""#),
        Some(Raw(b"ab".to_vec()))
    );
    assert_eq!(reads::<Raw>(&Schema::integer(), r#""ab""#), None);
    // text that isn't JSON's, which serde_json would hand over as bytes unchecked
    for body in [&b"\"a\x01b\""[..], br#""\ud800""#, b"\"\xff\""] {
        assert_eq!(deserialize_checked::<Raw>(&Schema::string(), body), None);
    }
    // anything else is handed over as it came, which this type refuses
    for body in ["1", "-1", "1.5", "true", "null", "[]", "{}"] {
        assert_eq!(reads::<Raw>(&Schema::any(), body), None, "{body}");
    }
}

#[test]
fn refuses_what_a_type_reads_out_of_turn_or_copied() {
    assert_eq!(
        reads::<RawBuffer>(&Schema::string(), r#""ab""#),
        Some(RawBuffer(b"ab".to_vec()))
    );
    assert!(reads::<ValueFirst>(&point(), r#"{"x": 1}"#).is_none());
    assert!(reads_copied::<String>(&Schema::integer(), r#""a""#).is_none());
    assert_eq!(reads::<Option<i64>>(&Schema::integer(), "null"), None);
}

#[test]
fn reads_a_skipped_value_as_its_schema_allows() {
    assert!(reads::<IgnoredAny>(&Schema::integer(), "1").is_some());
    assert!(reads::<IgnoredAny>(&Schema::integer(), r#""1""#).is_none());
    assert!(reads::<IgnoredAny>(&Schema::any(), r#"[["a", {"b": null}]]"#).is_some());
    assert!(deserialize_checked::<IgnoredAny>(&Schema::any(), b"[\"\xff\"]").is_none());
}

#[test]
fn refuses_a_repeated_key_and_a_missing_required_field() {
    let read = |schema: &Schema, body: &str| reads::<HashMap<String, Value>>(schema, body);
    let wide = Schema::object((0..70).map(|index| {
        let field = Field::new(format!("f{index}"), Schema::integer());
        if index == 0 { field } else { field.optional() }
    }));

    assert!(read(&point(), "{}").is_none());
    assert!(read(&point(), r#"{"label": "a"}"#).is_none());
    assert!(read(&point(), r#"{"x": 1, "x": 2}"#).is_none());
    assert!(read(&wide, r#"{"f0": 1, "f69": 1}"#).is_some());
    assert!(read(&wide, r#"{"f0": 1, "f69": 1, "f69": 2}"#).is_none());
    assert!(read(&wide, r#"{"f69": 1}"#).is_none());
    assert!(read(&Schema::map(Schema::integer()), r#"{"a": 1, "a": 2}"#).is_none());
    assert!(read(&Schema::any(), r#"{"a": 1, "a": 2}"#).is_none());
    assert!(reads_copied::<HashMap<String, i64>>(&Schema::any(), r#"{"a": 1}"#).is_some());
}

#[test]
fn reads_text_and_integers_as_validation_does() {
    let cases = [
        (Schema::enumeration("Colour", ["Red"]), r#""Red""#, true),
        (Schema::enumeration("Colour", ["Red"]), r#""Blue""#, false),
        (
            Schema::uuid(),
            r#""a8098c1a-f86e-11da-bd1a-00112444be1e""#,
            true,
        ),
        (Schema::uuid(), r#""a8098c1a""#, false),
        (Schema::date(), r#""2024-01-02""#, true),
        (Schema::date(), r#""2024-13-02""#, false),
        (Schema::time(), r#""10:00:00""#, true),
        (Schema::time(), r#""10:00:00Z""#, false),
        (Schema::time(), r#""noon""#, false),
        (Schema::date_time(), r#""2024-01-02T10:00:00Z""#, true),
        (Schema::date_time(), r#""2024-01-02T10:00:00""#, false),
        (Schema::naive_date_time(), r#""2024-01-02T10:00:00""#, true),
        (
            Schema::naive_date_time(),
            r#""2024-01-02T10:00:00Z""#,
            false,
        ),
        (Schema::date_time(), r#""later""#, false),
        (Schema::integer(), "9223372036854775807", true),
        (Schema::integer(), "9223372036854775808", false),
        (Schema::integer(), "-9223372036854775808", true),
        (Schema::number(), "9223372036854775808", true),
    ];
    for (schema, body, allowed) in cases {
        assert_eq!(
            shape_allowed(&schema, body),
            guide_allows(allowed, body),
            "{schema:?} {body}"
        );
    }
}

#[test]
fn hands_every_request_of_a_type_to_serde_json() {
    let any = Schema::any();

    assert_eq!(reads::<bool>(&any, "true"), Some(true));
    assert_eq!(reads::<i8>(&any, "-8"), Some(-8));
    assert_eq!(reads::<i16>(&any, "-16"), Some(-16));
    assert_eq!(reads::<i32>(&any, "-32"), Some(-32));
    assert_eq!(reads::<i64>(&any, "-64"), Some(-64));
    assert_eq!(reads::<u8>(&any, "8"), Some(8));
    assert_eq!(reads::<u16>(&any, "16"), Some(16));
    assert_eq!(reads::<u32>(&any, "32"), Some(32));
    assert_eq!(reads::<u64>(&any, "64"), Some(64));
    assert_eq!(reads::<f32>(&any, "0.5"), Some(0.5));
    assert_eq!(reads::<f64>(&any, "0.25"), Some(0.25));
    assert_eq!(reads::<char>(&any, r#""c""#), Some('c'));
    assert_eq!(reads::<String>(&any, r#""s""#), Some("s".to_owned()));
    assert_eq!(reads::<String>(&any, "1"), None);
    assert_eq!(reads::<Option<i64>>(&any, "null"), Some(None));
    assert_eq!(reads::<()>(&any, "null"), Some(()));
    assert_eq!(reads::<Unit>(&any, "null"), Some(Unit));
    assert_eq!(reads::<(i64, i64)>(&any, "[1, 2]"), Some((1, 2)));
    assert_eq!(reads::<Pair>(&any, "[1, 2]"), Some(Pair(1, 2)));
    assert!(reads::<IgnoredAny>(&any, "[1]").is_some());
    assert_eq!(reads::<Readable>(&any, "1"), Some(Readable(true)));
    // no schema holds a 128-bit integer, so serde_json handing one over is refused
    assert_eq!(reads::<i128>(&any, "1"), None);
    assert_eq!(reads::<u128>(&any, "1"), None);
    assert!(reads::<Vec<u8>>(&any, "[1]").is_some());
    assert!(reads::<serde_json::Map<String, Value>>(&any, "{}").is_some());
    assert_eq!(reads::<Value>(&any, "1 2"), None);
    assert_eq!(reads::<Value>(&any, "[1]"), Some(json!([1])));
}

#[test]
fn checks_constraints_as_validation_does() {
    let name = Schema::string().min_length(1).max_length(3);
    let quantity = Schema::integer()
        .greater_than_or_equal(0)
        .less_than(9)
        .multiple_of(2);
    let price = Schema::number().greater_than(0).less_than_or_equal(10);
    let tags = Schema::array(Schema::string()).min_length(1).max_length(2);
    let labels = Schema::map(Schema::integer()).max_length(1);
    let few = Schema::set(Schema::integer()).min_length(1).max_length(2);
    let many = Schema::set(Schema::integer()).min_length(2);
    let cases = [
        (&name, r#""abc""#, true),
        (&name, r#""ééé""#, true),
        (&name, r#""abcd""#, false),
        (&name, r#""""#, false),
        (&quantity, "8", true),
        (&quantity, "0", true),
        (&quantity, "3", false),
        (&quantity, "10", false),
        (&quantity, "-2", false),
        (&price, "10", true),
        (&price, "0.5", true),
        (&price, "0", false),
        (&price, "10.5", false),
        (&tags, r#"["a", "b"]"#, true),
        (&tags, "[]", false),
        (&tags, r#"["a", "b", "c"]"#, false),
        (&labels, r#"{"a": 1}"#, true),
        (&labels, r#"{"a": 1, "b": 2}"#, false),
        (&few, "[1, 2]", true),
        (&few, "[]", false),
        (&few, "[1, 1, 1]", false),
        (&many, "[1, 2]", false),
    ];
    for (schema, body, allowed) in cases {
        assert_eq!(
            shape_allowed(schema, body),
            guide_allows(allowed, body),
            "{schema:?} {body}"
        );
    }
}

#[cfg(feature = "regex")]
#[test]
fn checks_a_pattern() {
    let code = Schema::string().pattern("^[a-z]+$");

    assert!(shape_allowed(&code, r#""abc""#));
    assert!(!shape_allowed(&code, r#""ABC""#));
}

#[test]
fn reads_null_or_the_inner_value_where_the_schema_is_nullable() {
    let rating = Schema::nullable(Schema::integer_between(1, 5));
    let ratings = Schema::array(rating.clone());

    assert_eq!(reads::<Option<u8>>(&rating, "null"), Some(None));
    assert_eq!(reads::<Option<u8>>(&rating, "3"), Some(Some(3)));
    assert_eq!(reads::<Option<u8>>(&rating, "6"), None);
    assert_eq!(reads::<Option<u8>>(&rating, "\"3\""), None);
    assert_eq!(reads::<Option<u8>>(&Schema::integer(), "null"), None);
    assert_eq!(
        reads::<Vec<Option<u8>>>(&ratings, "[1, null]"),
        Some(vec![Some(1), None])
    );
    assert_eq!(reads::<Vec<Option<u8>>>(&ratings, "[null, 9]"), None);
}

// serde reads a missing `Option` as None whatever its schema, so a default for a nullable schema is left to validation too
#[test]
fn leaves_a_missing_field_of_a_nullable_schema_with_a_default_to_validation() {
    let labelled = |default: Value| {
        Schema::model(
            "Point",
            [
                Field::new("x", Schema::integer()),
                Field::new("label", Schema::nullable(Schema::string())).with_default(default),
            ],
        )
    };

    assert_eq!(
        reads::<Point>(&labelled(json!("origin")), r#"{"x": 1}"#),
        None
    );
    assert_eq!(
        reads::<Point>(&labelled(Value::Null), r#"{"x": 1}"#),
        Some(Point { x: 1, label: None })
    );
    assert_eq!(
        reads::<Point>(&labelled(json!("origin")), r#"{"x": 1, "label": null}"#),
        Some(Point { x: 1, label: None })
    );
}
