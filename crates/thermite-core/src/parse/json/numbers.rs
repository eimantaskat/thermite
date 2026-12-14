use std::fmt;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};

use super::builds_numbers;

// under `arbitrary_precision` serde_json keeps each number's text, so each float is read with its own reader, for the value and the refusal it gives without the feature
pub(super) fn read_numbers(body: &[u8], mut value: Value) -> Result<Value, serde_json::Error> {
    let mut path = Vec::new();
    if builds_numbers() || !refused_within(&mut value, &mut path) {
        return Ok(value);
    }
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let Err(error) = Follow(&path).deserialize(&mut deserializer);
    Err(error)
}

#[derive(Debug, PartialEq)]
enum Step<'value> {
    Key(&'value str),
    Index(usize),
}

// reads each float until the first, in document order, that serde_json refuses, whose path is left in `path`
fn refused_within<'value>(value: &'value mut Value, path: &mut Vec<Step<'value>>) -> bool {
    match value {
        Value::Number(number) => !read_number(number),
        Value::Array(items) => items
            .iter_mut()
            .enumerate()
            .any(|(index, item)| refused_at(item, Step::Index(index), path)),
        Value::Object(members) => members
            .iter_mut()
            .any(|(key, member)| refused_at(member, Step::Key(key), path)),
        Value::Null | Value::Bool(_) | Value::String(_) => false,
    }
}

fn refused_at<'value>(
    value: &'value mut Value,
    step: Step<'value>,
    path: &mut Vec<Step<'value>>,
) -> bool {
    path.push(step);
    let refused = refused_within(value, path);
    if !refused {
        path.pop();
    }
    refused
}

// without the feature serde_json reads `-0` and an integer past i64 and u64 as a float
fn read_number(number: &mut Number) -> bool {
    if number.is_u64() || (number.is_i64() && number.as_i64() != Some(0)) {
        return true;
    }
    match serde_json::from_str::<f64>(&number.to_string())
        .ok()
        .and_then(Number::from_f64)
    {
        Some(float) => {
            *number = float;
            true
        }
        None => false,
    }
}

enum Never {}

// walks the body down `path` and reads the number at its end as f64, which serde_json refuses where it stands
struct Follow<'path>(&'path [Step<'path>]);

impl<'de> DeserializeSeed<'de> for Follow<'_> {
    type Value = Never;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Never, D::Error> {
        match self.0.split_first() {
            None => f64::deserialize(deserializer)
                .and_then(|_| Err(de::Error::custom("number within range"))),
            Some((Step::Key(wanted), rest)) => {
                deserializer.deserialize_map(Member { wanted, rest })
            }
            Some((Step::Index(wanted), rest)) => deserializer.deserialize_seq(Item {
                wanted: *wanted,
                rest,
            }),
        }
    }
}

struct Member<'path> {
    wanted: &'path str,
    rest: &'path [Step<'path>],
}

impl<'de> Visitor<'de> for Member<'_> {
    type Value = Never;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the object read before")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut members: A) -> Result<Never, A::Error> {
        while let Some(key) = members.next_key::<String>()? {
            if key == self.wanted {
                return members.next_value_seed(Follow(self.rest));
            }
            members.next_value::<IgnoredAny>()?;
        }
        Err(de::Error::custom("no member at the path"))
    }
}

struct Item<'path> {
    wanted: usize,
    rest: &'path [Step<'path>],
}

impl<'de> Visitor<'de> for Item<'_> {
    type Value = Never;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the array read before")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Never, A::Error> {
        for _ in 0..self.wanted {
            items.next_element::<IgnoredAny>()?;
        }
        match items.next_element_seed(Follow(self.rest))? {
            Some(never) => match never {},
            None => Err(de::Error::custom("no item at the path")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn follow(body: &[u8], path: &[Step<'_>]) -> String {
        let mut deserializer = serde_json::Deserializer::from_slice(body);
        let Err(error) = Follow(path).deserialize(&mut deserializer);
        error.to_string()
    }

    #[test]
    fn keeps_a_document_whose_numbers_f64_holds() {
        let value = json!({"a": [1, -2.5, {"b": 1e300}], "c": null, "d": "e"});
        let mut copy = value.clone();
        let mut path = Vec::new();

        assert!(!refused_within(&mut copy, &mut path));
        assert_eq!(path, []);
        assert_eq!(read_numbers(b"", value.clone()).unwrap(), value);
    }

    // near f64's largest value serde_json's reader and an exactly rounded one disagree, either way
    #[test]
    fn reads_each_number_as_serde_json_reads_it_without_the_feature() {
        for text in [
            "1.797693134862315808e308",
            "1.7976931348623158e308",
            "1.7976931348623159e308",
            "1.79769313486231581e308",
            "1e400",
            "-1e999",
            "2.5",
            "1e2",
            "-0",
            "0",
            "-1",
            "18446744073709551616",
        ] {
            let read = serde_json::from_str::<f64>(text).ok().map(f64::to_bits);
            match serde_json::from_str::<Number>(text) {
                Ok(mut number) => {
                    assert_eq!(read_number(&mut number), read.is_some(), "{text}");
                    assert!(
                        read.is_none() || number.as_f64().map(f64::to_bits) == read,
                        "{text}"
                    );
                }
                Err(_) => assert_eq!(read, None, "{text}"),
            }
        }
    }

    // as serde_json refuses it on its own without `arbitrary_precision`
    #[test]
    fn refuses_the_number_at_the_end_of_the_path_where_it_stands() {
        let nested = [Step::Key("bb"), Step::Key("c"), Step::Index(1)];

        let cases: [(&[u8], &[Step<'_>]); 2] = [
            (b"[1, 1e400]", &[Step::Index(1)]),
            (
                b"{\"a\": 1, \"b\\u0062\": {\"c\": [true, -1e999]}}",
                &nested,
            ),
        ];
        for (body, path) in cases {
            let refused = follow(body, path);

            assert!(
                refused.starts_with("number out of range at line 1"),
                "{refused}"
            );
            let read = serde_json::from_slice::<Value>(body).map_err(|error| error.to_string());
            assert!(!builds_numbers() || read == Err(refused));
        }
    }

    // the body was read once already, so these only answer a path that doesn't fit it
    #[test]
    fn fails_where_the_path_does_not_fit_the_body() {
        assert_eq!(follow(b"1", &[]), "number within range");
        assert_eq!(
            follow(br#"{"a": 1}"#, &[Step::Key("b")]),
            "no member at the path at line 1 column 8"
        );
        assert_eq!(
            follow(b"[1]", &[Step::Index(3)]),
            "no item at the path at line 1 column 3"
        );
        assert_eq!(
            follow(b"[1]", &[Step::Key("a")]),
            "invalid type: sequence, expected the object read before at line 1 column 0"
        );
        assert_eq!(
            follow(br#"{"a": 1}"#, &[Step::Index(0)]),
            "invalid type: map, expected the array read before at line 1 column 0"
        );
    }
}
