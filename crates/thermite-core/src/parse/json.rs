use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::sync::OnceLock;

use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::map::Entry;
use serde_json::{Map, Number, Value};

// a JSON document as serde_json's `Value` reads it, but refusing an object that repeats a key, which `Value` would take the last of
pub(crate) fn parse_json(body: &[u8]) -> Result<Value, serde_json::Error> {
    if builds_numbers() {
        build(body)
    } else {
        check_then_read(body)
    }
}

// serde_json's `arbitrary_precision`, which any crate in the build can turn on, hands a visitor each number as a map, so the one pass that builds the value is used only when it reads a number as one
fn builds_numbers() -> bool {
    static BUILDS_NUMBERS: OnceLock<bool> = OnceLock::new();
    *BUILDS_NUMBERS.get_or_init(|| matches!(build(b"1"), Ok(Value::Number(_))))
}

fn build(body: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice::<Built>(body).map(|Built(value)| value)
}

// a pass looking only for repeated keys, then serde_json's own, whatever its features
fn check_then_read(body: &[u8]) -> Result<Value, serde_json::Error> {
    check_unique_keys(body)?;
    serde_json::from_slice(body)
}

// refuses a document that isn't JSON or has an object repeating a key, reading nothing from it
pub(crate) fn check_unique_keys(body: &[u8]) -> Result<(), serde_json::Error> {
    serde_json::from_slice::<UniqueKeys>(body).map(|UniqueKeys| ())
}

// a value built while its objects are checked for repeated keys
struct Built(Value);

impl<'de> Deserialize<'de> for Built {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(BuiltVisitor).map(Self)
    }
}

struct BuiltVisitor;

impl<'de> Visitor<'de> for BuiltVisitor {
    type Value = Value;

    // only a type mismatch asks, which `deserialize_any` never meets in JSON
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    // serde_json hands over only finite numbers, which `from_f64` takes
    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut values = Vec::with_capacity(items.size_hint().unwrap_or(0));
        while let Some(Built(value)) = items.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut members: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = members.next_key::<String>()? {
            match object.entry(key) {
                Entry::Vacant(entry) => {
                    let Built(value) = members.next_value()?;
                    entry.insert(value);
                }
                Entry::Occupied(entry) => return Err(duplicate_key(entry.key())),
            }
        }
        Ok(Value::Object(object))
    }
}

// raised before the repeated key's value is read, so the error points at the key's closing quote
fn duplicate_key<E: de::Error>(key: &str) -> E {
    E::custom(format_args!("{DUPLICATE_KEY}{key}`"))
}

const DUPLICATE_KEY: &str = "duplicate key `";

// the message with the repeated key it names shortened by `cut`
pub(crate) fn cut_duplicate_key(message: &str, cut: impl FnOnce(&str) -> &str) -> Cow<'_, str> {
    match message
        .strip_prefix(DUPLICATE_KEY)
        .and_then(|rest| rest.strip_suffix('`'))
    {
        Some(key) => Cow::Owned(format!("{DUPLICATE_KEY}{}`", cut(key))),
        None => Cow::Borrowed(message),
    }
}

// a document checked for repeated keys and otherwise skipped
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueKeysVisitor)
    }
}

struct UniqueKeysVisitor;

impl<'de> Visitor<'de> for UniqueKeysVisitor {
    type Value = UniqueKeys;

    // only a type mismatch asks, which `deserialize_any` never meets in JSON
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_i64<E>(self, _: i64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_u64<E>(self, _: u64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_f64<E>(self, _: f64) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_str<E>(self, _: &str) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_unit<E>(self) -> Result<UniqueKeys, E> {
        Ok(UniqueKeys)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<UniqueKeys, A::Error> {
        while items.next_element::<UniqueKeys>()?.is_some() {}
        Ok(UniqueKeys)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut members: A) -> Result<UniqueKeys, A::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = members.next_key_seed(Key)? {
            if keys.contains(&key) {
                return Err(duplicate_key(&key));
            }
            members.next_value::<UniqueKeys>()?;
            keys.insert(key);
        }
        Ok(UniqueKeys)
    }
}

// a key borrowed from the body when it holds no escape
struct Key;

impl<'de> DeserializeSeed<'de> for Key {
    type Value = Cow<'de, str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for Key {
    type Value = Cow<'de, str>;

    // a JSON key is always a string
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_borrowed_str<E>(self, key: &'de str) -> Result<Self::Value, E> {
        Ok(Cow::Borrowed(key))
    }

    fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
        Ok(Cow::Owned(key.to_owned()))
    }
}

#[cfg(test)]
// `both` fails the test when the two parsers disagree
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    // either parser, after checking that the other gives the same value or the same error at the same place
    fn both(body: &[u8]) -> Result<Value, serde_json::Error> {
        let built = build(body);
        let read = check_then_read(body);
        match (&built, &read) {
            (Ok(built), Ok(read)) => assert_eq!(built, read),
            (Err(built), Err(read)) => assert_eq!(built.to_string(), read.to_string()),
            _ => panic!("the parsers disagree: {built:?} and {read:?}"),
        }
        built
    }

    #[test]
    fn builds_the_value_in_one_pass_when_numbers_come_as_numbers() {
        assert!(builds_numbers());
    }

    #[test]
    fn reads_what_serde_json_reads() {
        let text =
            r#"{"a": [1, -2, 3.5, 18446744073709551615, true, null, "xé"], "b": {}, "c": []}"#;

        assert_eq!(
            both(text.as_bytes()).unwrap(),
            serde_json::from_str::<Value>(text).unwrap()
        );
    }

    #[test]
    fn keeps_the_order_keys_are_sent_in() {
        let parsed = both(br#"{"z": 1, "a": 2, "m": 3}"#).unwrap();

        let keys: Vec<&String> = parsed.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["z", "a", "m"]);
    }

    #[test]
    fn refuses_a_repeated_key_at_any_depth() {
        for (text, key) in [
            (r#"{"a": 1, "a": 2}"#, "a"),
            (r#"{"a": 1, "b": 2, "a": 1}"#, "a"),
            (r#"[{"x": {"y": 1, "y": {}}}]"#, "y"),
            (r#"{"": 1, "": 1}"#, ""),
        ] {
            let error = both(text.as_bytes()).unwrap_err();

            assert!(
                error
                    .to_string()
                    .starts_with(&format!("duplicate key `{key}`")),
                "{text}: {error}"
            );
        }
    }

    #[test]
    fn points_at_the_end_of_the_repeated_key() {
        let error = both(br#"{"a": 1, "a": 2}"#).unwrap_err();

        assert_eq!((error.line(), error.column()), (1, 12));
    }

    #[test]
    fn keys_equal_once_unescaped_are_the_same_key() {
        // the escape is built here, so the source shows it as written
        let escaped = |text: &str| text.replace('^', &char::from(92).to_string());

        assert!(both(escaped(r#"{"a": 1, "^u0061": 2}"#).as_bytes()).is_err());
        assert!(both(escaped(r#"{"^u0061": 1, "b": 2}"#).as_bytes()).is_ok());
    }

    #[test]
    fn the_same_key_in_different_objects_is_no_repeat() {
        let parsed = both(br#"{"a": {"a": 1}, "b": [{"a": 1}, {"a": 2}]}"#).unwrap();

        assert_eq!(parsed, json!({"a": {"a": 1}, "b": [{"a": 1}, {"a": 2}]}));
    }

    #[test]
    fn reports_the_first_problem_in_the_document() {
        let repeat_first = both(br#"{"a": 1, "a": 2, }"#).unwrap_err();
        let syntax_first = both(br#"{"a": 1 , , "a": 2}"#).unwrap_err();

        assert!(repeat_first.to_string().starts_with("duplicate key"));
        assert!(!syntax_first.to_string().starts_with("duplicate key"));
    }

    #[test]
    fn keeps_serde_json_nesting_limit() {
        let deep = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));

        assert!(both(deep(127).as_bytes()).is_ok());
        assert!(both(deep(128).as_bytes()).is_err());
    }

    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::from),
            any::<u64>().prop_map(Value::from),
            (-1e300f64..1e300).prop_map(Value::from),
            ".{0,8}".prop_map(Value::String),
        ];
        leaf.prop_recursive(4, 32, 6, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
                proptest::collection::vec((".{0,4}", inner), 0..6)
                    .prop_map(|members| Value::Object(members.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #[test]
        fn reads_any_document_without_repeated_keys_as_serde_json_does(value in json_value()) {
            let text = serde_json::to_string(&value).unwrap();

            prop_assert_eq!(
                both(text.as_bytes()).unwrap(),
                serde_json::from_str::<Value>(&text).unwrap()
            );
        }

        #[test]
        fn refuses_an_object_written_with_a_key_twice(key in ".{0,4}", first in json_value(), second in json_value()) {
            let key = serde_json::to_string(&key).unwrap();
            let text = format!(
                "{{{key}: {}, {key}: {}}}",
                serde_json::to_string(&first).unwrap(),
                serde_json::to_string(&second).unwrap()
            );

            prop_assert!(both(text.as_bytes()).is_err());
        }
    }
}
