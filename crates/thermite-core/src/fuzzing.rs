//! The parsers the fuzz targets call directly, outside any request; not part of the public API.

use serde_json::Value;

use crate::parse;
use crate::schema::{Schema, Source};
use crate::validation::{ErrorReport, Location};

/// Parses a JSON body as a route reads it, refusing an object that repeats a key.
///
/// # Errors
///
/// When the body isn't JSON or repeats a key.
pub fn parse_json(body: &[u8]) -> Result<Value, serde_json::Error> {
    parse::parse_json(body)
}

/// Parses a JSON body in the one pass used while `serde_json` hands floats over as numbers.
///
/// # Errors
///
/// As [`parse_json`].
pub fn parse_json_in_one_pass(body: &[u8]) -> Result<Value, serde_json::Error> {
    parse::parse_json_in_one_pass(body)
}

/// Parses a JSON body in the two passes used under `serde_json`'s `arbitrary_precision`.
///
/// # Errors
///
/// As [`parse_json`].
pub fn parse_json_in_two_passes(body: &[u8]) -> Result<Value, serde_json::Error> {
    parse::parse_json_in_two_passes(body)
}

/// Parses and validates a JSON body against `schema` as a route does, giving the value its handler reads, or `None` where the route answers 400 or 422.
#[must_use]
pub fn validate_json(schema: &Schema, body: &[u8]) -> Option<Value> {
    let input = parse::parse_json(body).ok()?;
    let report = ErrorReport::new(usize::MAX, usize::MAX);
    schema
        .validate(input, Source::Json, &Location::root("body"), &report)
        .ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Field;

    #[test]
    fn each_parser_reads_a_document_and_refuses_a_repeated_key() {
        let parsers = [parse_json, parse_json_in_one_pass, parse_json_in_two_passes];
        for parse in parsers {
            assert_eq!(parse(br#"{"a": [1]}"#).unwrap(), json!({"a": [1]}));
            assert!(parse(br#"{"a": 1, "a": 2}"#).is_err());
        }
    }

    #[test]
    fn validates_a_body_as_a_route_does() {
        let schema = Schema::object([Field::new("count", Schema::integer())]);

        assert_eq!(
            validate_json(&schema, br#"{"count": 2}"#),
            Some(json!({"count": 2}))
        );
        assert_eq!(validate_json(&schema, br#"{"count": "x"}"#), None);
        assert_eq!(validate_json(&schema, b"{"), None);
    }
}
