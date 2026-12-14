use std::any::{Any, TypeId};
use std::fmt;
use std::sync::Arc;

use serde::de::DeserializeOwned;

use crate::schema::Schema;

/// Turns a JSON body straight into what the handler takes, skipping validation for bodies that need none.
///
/// A route given a decoder tries it first; the result reaches the handler through
/// [`Arguments::take_decoded_body`](crate::Arguments::take_decoded_body). The decoder is
/// handed the route's body schema, and [`deserialize_checked`] reads a body with serde while
/// checking every value against it as validation would, constraints included.
///
/// A decoder that checks the schema so says through [`checks_schema`](Self::checks_schema)
/// and is tried on every JSON body. Any other is taken to know types alone: it is kept only
/// where the body schema holds no constraint, such as
/// [`Schema::max_length`](crate::Schema::max_length), no date or time, no
/// [map](crate::Schema::map) or [any value](crate::Schema::any), whose repeated keys it may
/// miss, and only objects that forbid unknown fields through
/// [`UnknownFields::DecoderForbids`](crate::UnknownFields::DecoderForbids), which tells the
/// core that the decoder refuses such keys, and so their repeats, itself.
///
/// When `serde_json`'s `arbitrary_precision` feature is on in the build, which hands a decoder
/// each float as a map that no schema can tell from an object, no decoder is tried and every
/// body is validated.
pub trait BodyDecoder: Any + Send + Sync {
    /// Decodes `body`, declared with `schema`, or returns `None` to hand it to validation, which coerces it or answers 422.
    ///
    /// `Some` must hold only a value that validation would also accept.
    fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>>;

    /// Whether the decoder refuses whatever validation refuses, as one reading through [`deserialize_checked`] does; `false` by default.
    fn checks_schema(&self) -> bool {
        false
    }
}

/// Reads `body` as JSON into `T` with serde, giving up on any value that `schema` doesn't allow.
///
/// serde reads some bodies into a type that validation refuses: a struct from an array of its
/// fields, a unit variant from `{"Variant": null}`, or, through a hand-written `Deserialize`,
/// a repeated key, a skipped value of any kind or text that isn't valid JSON. Here every value
/// is checked as validation checks it, whatever the type asks for: its shape (an object for
/// an object, a list for a list, null only for an optional field), an integer within its
/// type's range, an enumeration's name, the grammar of a date, time or UUID, and an object
/// holding each required field once and no field its schema doesn't declare; and every
/// constraint, such as a string's [`max_length`](Schema::max_length). So a body read this way
/// is one validation would also accept. Since a set's length counts the items told apart, a
/// set with a [`min_length`](Schema::min_length) above 1 is always left to validation.
///
/// ```
/// use thermite_core::{Field, Schema, deserialize_checked};
///
/// let point = Schema::object([Field::new("x", Schema::integer())]);
///
/// assert_eq!(deserialize_checked::<(i64,)>(&point, br#"[1]"#), None);
/// assert_eq!(
///     deserialize_checked::<std::collections::HashMap<String, i64>>(&point, br#"{"x": 1}"#)
///         .map(|point| point["x"]),
///     Some(1)
/// );
/// ```
#[must_use]
pub fn deserialize_checked<T: DeserializeOwned>(schema: &Schema, body: &[u8]) -> Option<T> {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let value = T::deserialize(schema.guide(&mut deserializer)).ok()?;
    deserializer.end().ok()?;
    Some(value)
}

#[derive(Clone)]
pub(crate) struct Decoder(Arc<dyn BodyDecoder>);

impl Decoder {
    pub(crate) fn new(decoder: impl BodyDecoder) -> Self {
        Self(Arc::new(decoder))
    }

    pub(crate) fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
        self.0.decode(body, schema)
    }

    pub(crate) fn checks_schema(&self) -> bool {
        self.0.checks_schema()
    }

    fn type_id(&self) -> TypeId {
        let decoder: &dyn Any = &*self.0;
        decoder.type_id()
    }
}

// decoders of one type decode alike, so describing a route twice gives equal descriptions
impl PartialEq for Decoder {
    fn eq(&self, other: &Self) -> bool {
        self.type_id() == other.type_id()
    }
}

impl Eq for Decoder {}

impl fmt::Debug for Decoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Decoder")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Integer;

    impl BodyDecoder for Integer {
        fn decode(&self, body: &[u8], _: &Schema) -> Option<Box<dyn Any + Send>> {
            let text = std::str::from_utf8(body).ok()?;
            Some(Box::new(text.parse::<i64>().ok()?))
        }
    }

    struct Text;

    impl BodyDecoder for Text {
        fn decode(&self, body: &[u8], _: &Schema) -> Option<Box<dyn Any + Send>> {
            Some(Box::new(String::from_utf8_lossy(body).into_owned()))
        }
    }

    #[test]
    fn decoders_are_equal_when_their_types_are() {
        assert_eq!(Decoder::new(Integer), Decoder::new(Integer));
        assert_ne!(Decoder::new(Integer), Decoder::new(Text));
        assert_eq!(format!("{:?}", Decoder::new(Text)), "Decoder");
    }

    #[test]
    fn hands_back_what_the_decoder_made() {
        let decoded = Decoder::new(Integer).decode(b"42", &Schema::integer());

        assert_eq!(
            decoded.and_then(|value| value.downcast::<i64>().ok()),
            Some(Box::new(42))
        );
        assert!(
            Decoder::new(Integer)
                .decode(b"forty-two", &Schema::integer())
                .is_none()
        );
        assert!(
            Decoder::new(Text)
                .decode(b"text", &Schema::string())
                .is_some()
        );
    }
}
