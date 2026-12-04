mod members;

use std::fmt;

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};

use super::date_time::{Date, DateTime, Time};
use super::{Field, IntegerRange, Kind, Models, Offset, Schema, uuid};
use members::{Items, Members, Values};

const REFUSED: &str = "a value the schema does not allow";

// what an any value holds at any depth, guided still so that skipped and byte-read values are read as JSON
static ANY: Schema = Schema {
    kind: Kind::Any,
    constraints: None,
};

// what a value may be where it sits: its schema, whether it may be null, and the models around it
#[derive(Clone, Copy)]
struct Guide<'schema> {
    schema: &'schema Schema,
    nullable: bool,
    models: Models<'schema>,
}

// what the schema makes of a value, a reference followed to its model
enum Target<'schema> {
    // any value, or a reference to no model, which validation passes unchecked too
    Unchecked,
    Text(TextKind<'schema>),
    Integer(Option<IntegerRange>),
    Number,
    Boolean,
    Items(&'schema Schema),
    Values(&'schema Schema),
    Fields {
        name: Option<&'schema str>,
        object: &'schema Schema,
        fields: &'schema [Field],
    },
    // a file, which JSON can't hold
    Nothing,
}

#[derive(Clone, Copy)]
enum TextKind<'schema> {
    Plain,
    Enumeration(&'schema [String]),
    Date,
    Time,
    DateTime(Offset),
    Uuid,
}

impl TextKind<'_> {
    // what validation reads from text of this kind, so a decoder can't take what validation refuses
    fn allows(self, text: &str) -> bool {
        match self {
            Self::Plain => true,
            Self::Enumeration(values) => values.iter().any(|value| value == text),
            Self::Date => Date::parse(text).is_ok(),
            Self::Time => matches!(Time::parse(text), Ok((_, None))),
            Self::DateTime(offset) => DateTime::parse(text)
                .is_ok_and(|parsed| parsed.has_offset() == matches!(offset, Offset::Required)),
            Self::Uuid => uuid::parse(text).is_ok(),
        }
    }
}

impl<'schema> Guide<'schema> {
    fn new(schema: &'schema Schema, nullable: bool, models: Models<'schema>) -> Self {
        Self {
            schema,
            nullable,
            models,
        }
    }

    fn target(&self) -> Target<'schema> {
        let schema = match &self.schema.kind {
            Kind::Reference(name) => match self.models.find(name) {
                Some(model) => model,
                None => return Target::Unchecked,
            },
            _ => self.schema,
        };
        match &schema.kind {
            Kind::String(_) => Target::Text(TextKind::Plain),
            Kind::Enumeration { values, .. } => Target::Text(TextKind::Enumeration(values)),
            Kind::Date => Target::Text(TextKind::Date),
            Kind::Time => Target::Text(TextKind::Time),
            Kind::DateTime(offset) => Target::Text(TextKind::DateTime(*offset)),
            Kind::Uuid => Target::Text(TextKind::Uuid),
            Kind::Integer(range) => Target::Integer(*range),
            Kind::Number => Target::Number,
            Kind::Boolean => Target::Boolean,
            Kind::Array(items) | Kind::Set(items) => Target::Items(items),
            Kind::Map(values) => Target::Values(values),
            Kind::Object { name, fields } => Target::Fields {
                name: name.as_deref(),
                object: schema,
                fields,
            },
            Kind::Any | Kind::Reference(_) => Target::Unchecked,
            Kind::File => Target::Nothing,
        }
    }

    // an element, a map's value or a key, which is never a missing field
    fn inside(self, schema: &'schema Schema) -> Self {
        Self::new(schema, false, self.models)
    }

    fn allows_null(&self) -> bool {
        self.nullable || matches!(self.target(), Target::Unchecked)
    }

    fn allows_text(&self, text: &str) -> bool {
        match self.target() {
            Target::Unchecked => true,
            Target::Text(kind) => kind.allows(text),
            _ => false,
        }
    }

    // like validation, an integer fits its type's range, or an i64 without one
    fn allows_integer(&self, integer: i128) -> bool {
        match self.target() {
            Target::Unchecked | Target::Number => true,
            Target::Integer(Some(IntegerRange { minimum, maximum })) => {
                (minimum..=maximum).contains(&integer)
            }
            Target::Integer(None) => i64::try_from(integer).is_ok(),
            _ => false,
        }
    }

    fn allows_float(&self) -> bool {
        matches!(self.target(), Target::Unchecked | Target::Number)
    }

    fn allows_boolean(&self) -> bool {
        matches!(self.target(), Target::Unchecked | Target::Boolean)
    }
}

fn refused<E: de::Error, T>() -> Result<T, E> {
    Err(E::custom(REFUSED))
}

// a deserializer that refuses, before the type reads it, any value the schema doesn't allow
pub(super) struct Guided<'schema, D> {
    guide: Guide<'schema>,
    inner: D,
}

impl<'schema, D> Guided<'schema, D> {
    pub(super) fn new(schema: &'schema Schema, inner: D) -> Self {
        Self {
            guide: Guide::new(schema, false, Models::default()),
            inner,
        }
    }

    fn split<V>(self, visitor: V) -> (D, Checked<'schema, V>) {
        let checked = Checked {
            guide: self.guide,
            visitor,
        };
        (self.inner, checked)
    }
}

macro_rules! forward_deserialize {
    ($($method:ident($($argument:ident: $type:ty),*);)*) => {$(
        fn $method<V: Visitor<'de>>(
            self,
            $($argument: $type,)*
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            let (inner, visitor) = self.split(visitor);
            inner.$method($($argument,)* visitor)
        }
    )*};
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Guided<'_, D> {
    type Error = D::Error;

    forward_deserialize! {
        deserialize_any();
        deserialize_bool();
        deserialize_i8();
        deserialize_i16();
        deserialize_i32();
        deserialize_i64();
        deserialize_i128();
        deserialize_u8();
        deserialize_u16();
        deserialize_u32();
        deserialize_u64();
        deserialize_u128();
        deserialize_f32();
        deserialize_f64();
        deserialize_char();
        deserialize_str();
        deserialize_string();
        deserialize_option();
        deserialize_unit();
        deserialize_unit_struct(name: &'static str);
        deserialize_newtype_struct(name: &'static str);
        deserialize_seq();
        deserialize_tuple(length: usize);
        deserialize_tuple_struct(name: &'static str, length: usize);
        deserialize_map();
        deserialize_struct(name: &'static str, fields: &'static [&'static str]);
        deserialize_identifier();
    }

    // serde_json hands bytes over without checking them as text, so they are read as a string and given as its bytes
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let (inner, visitor) = self.split(AsBytes(visitor));
        inner.deserialize_any(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_bytes(visitor)
    }

    // serde_json reads `{"Variant": null}` as a unit variant too, where the schema holds only its name
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.guide.target() {
            Target::Unchecked => self.inner.deserialize_enum(name, variants, visitor),
            Target::Text(_) => {
                let (inner, visitor) = self.split(VariantName(visitor));
                inner.deserialize_str(visitor)
            }
            _ => refused(),
        }
    }

    // a skipped value is read and checked all the same, as validation reads every value
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let (inner, visitor) = self.split(visitor);
        inner.deserialize_any(visitor)
    }

    fn is_human_readable(&self) -> bool {
        self.inner.is_human_readable()
    }
}

// the visitor the type gave, called only with a value the schema allows
struct Checked<'schema, V> {
    guide: Guide<'schema>,
    visitor: V,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Checked<'_, V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.visitor.expecting(formatter)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        if !self.guide.allows_boolean() {
            return refused();
        }
        self.visitor.visit_bool(value)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        if !self.guide.allows_integer(i128::from(value)) {
            return refused();
        }
        self.visitor.visit_i64(value)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        if !self.guide.allows_integer(i128::from(value)) {
            return refused();
        }
        self.visitor.visit_u64(value)
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        if !self.guide.allows_float() {
            return refused();
        }
        self.visitor.visit_f64(value)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        if !self.guide.allows_text(value) {
            return refused();
        }
        self.visitor.visit_str(value)
    }

    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Self::Value, E> {
        if !self.guide.allows_text(value) {
            return refused();
        }
        self.visitor.visit_borrowed_str(value)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        if !self.guide.allows_null() {
            return refused();
        }
        self.visitor.visit_none()
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        if !self.guide.allows_null() {
            return refused();
        }
        self.visitor.visit_unit()
    }

    fn visit_some<Inner: Deserializer<'de>>(
        self,
        deserializer: Inner,
    ) -> Result<Self::Value, Inner::Error> {
        let guide = Guide::new(self.guide.schema, false, self.guide.models);
        self.visitor.visit_some(Guided {
            guide,
            inner: deserializer,
        })
    }

    fn visit_newtype_struct<Inner: Deserializer<'de>>(
        self,
        deserializer: Inner,
    ) -> Result<Self::Value, Inner::Error> {
        self.visitor.visit_newtype_struct(Guided {
            guide: self.guide,
            inner: deserializer,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, sequence: A) -> Result<Self::Value, A::Error> {
        let items = match self.guide.target() {
            Target::Unchecked => &ANY,
            Target::Items(items) => items,
            _ => return refused(),
        };
        self.visitor
            .visit_seq(Items::new(self.guide.inside(items), sequence))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let values = match self.guide.target() {
            Target::Unchecked => &ANY,
            Target::Values(values) => values,
            Target::Fields {
                name,
                object,
                fields,
            } => {
                let models = self.guide.models;
                let mut members = Members::new(fields, models.within(name, object), map);
                let value = self.visitor.visit_map(&mut members)?;
                members.finish()?;
                return Ok(value);
            }
            _ => return refused(),
        };
        self.visitor
            .visit_map(Values::new(self.guide.inside(values), map))
    }
}

// the variant's name, already checked as the text the schema allows, handed to the type as a unit variant
struct VariantName<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for VariantName<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(formatter)
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<Self::Value, E> {
        self.0.visit_enum(de::value::StrDeserializer::new(name))
    }

    fn visit_borrowed_str<E: de::Error>(self, name: &'de str) -> Result<Self::Value, E> {
        self.0
            .visit_enum(de::value::BorrowedStrDeserializer::new(name))
    }
}

// a type that asked for bytes, given the bytes of text read as JSON and anything else as it came
struct AsBytes<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for AsBytes<V> {
    type Value = V::Value;

    // serde_json's `deserialize_any` never names what it expected, so this is not reached through it
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(formatter)
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
        self.0.visit_bytes(text.as_bytes())
    }

    fn visit_borrowed_str<E: de::Error>(self, text: &'de str) -> Result<Self::Value, E> {
        self.0.visit_borrowed_bytes(text.as_bytes())
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        self.0.visit_bool(value)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        self.0.visit_i64(value)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        self.0.visit_u64(value)
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        self.0.visit_f64(value)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.0.visit_unit()
    }

    fn visit_seq<A: SeqAccess<'de>>(self, sequence: A) -> Result<Self::Value, A::Error> {
        self.0.visit_seq(sequence)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.0.visit_map(map)
    }
}

#[cfg(test)]
mod tests;
