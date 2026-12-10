mod members;
mod target;
mod visitors;

use std::fmt;

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};

use super::coerce::lengths;
use super::constraints::Constraints;
use super::{IntegerRange, Kind, Models, Schema};
use members::{Counted, Items, Members, Values};
use target::{Target, TextKind};
use visitors::{AsBytes, VariantName};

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

impl<'schema> Guide<'schema> {
    fn new(schema: &'schema Schema, nullable: bool, models: Models<'schema>) -> Self {
        if let Kind::Nullable(inner) = &schema.kind {
            return Self {
                schema: inner,
                nullable: true,
                models,
            };
        }
        Self {
            schema,
            nullable,
            models,
        }
    }

    fn target(&self) -> Target<'schema> {
        self.constrained().0
    }

    // the target, with the constraints of the schema or of the model a reference stands for
    fn constrained(&self) -> (Target<'schema>, Option<&'schema Constraints>) {
        let schema = match &self.schema.kind {
            Kind::Reference(name) => match self.models.find(name) {
                Some(model) => model,
                None => return (Target::Unchecked, None),
            },
            _ => self.schema,
        };
        let target = match &schema.kind {
            Kind::String(_) => Target::Text(TextKind::Plain),
            Kind::Enumeration { values, .. } => Target::Text(TextKind::Enumeration(values)),
            Kind::Date => Target::Text(TextKind::Date),
            Kind::Time => Target::Text(TextKind::Time),
            Kind::DateTime(offset) => Target::Text(TextKind::DateTime(*offset)),
            Kind::Uuid => Target::Text(TextKind::Uuid),
            Kind::Integer(range) => Target::Integer(*range),
            Kind::Number => Target::Number,
            Kind::Boolean => Target::Boolean,
            Kind::Array(items) => Target::Items {
                items,
                distinct: false,
            },
            Kind::Set(items) => Target::Items {
                items,
                distinct: true,
            },
            Kind::Map(values) => Target::Values(values),
            Kind::Object { name, fields } => Target::Fields {
                name: name.as_deref(),
                object: schema,
                fields,
            },
            Kind::Any | Kind::Reference(_) => Target::Unchecked,
            // `new` unwraps a nullable schema, so one here could only be refused
            Kind::File | Kind::Nullable(_) => Target::Nothing,
        };
        (target, schema.constraints.as_deref())
    }

    // an element, a map's value or a key, which is never a missing field
    fn inside(self, schema: &'schema Schema) -> Self {
        Self::new(schema, false, self.models)
    }

    fn allows_null(&self) -> bool {
        self.nullable || matches!(self.target(), Target::Unchecked)
    }

    fn allows_text(&self, text: &str) -> bool {
        let (target, constraints) = self.constrained();
        match target {
            Target::Unchecked => true,
            Target::Text(kind) => kind.allows(text, constraints),
            _ => false,
        }
    }

    // like validation, an integer meets its constraints, then fits its type's range, or an i64 without one
    fn allows_integer(&self, integer: i128) -> bool {
        let (target, constraints) = self.constrained();
        match target {
            Target::Unchecked => true,
            // validation reads the integer as a float here too
            #[allow(clippy::cast_precision_loss)]
            Target::Number => allows_number(constraints, integer as f64),
            Target::Integer(range) => {
                constraints
                    .is_none_or(|constraints| allows_constrained_integer(constraints, integer))
                    && match range {
                        Some(IntegerRange { minimum, maximum }) => {
                            (minimum..=maximum).contains(&integer)
                        }
                        None => i64::try_from(integer).is_ok(),
                    }
            }
            _ => false,
        }
    }

    fn allows_float(&self, float: f64) -> bool {
        let (target, constraints) = self.constrained();
        match target {
            Target::Unchecked => true,
            Target::Number => allows_number(constraints, float),
            _ => false,
        }
    }

    fn allows_boolean(&self) -> bool {
        matches!(self.target(), Target::Unchecked | Target::Boolean)
    }
}

fn allows_number(constraints: Option<&Constraints>, number: f64) -> bool {
    constraints.is_none_or(|constraints| allows_constrained_number(constraints, number))
}

// the constraint checks stay out of line, so that a value without constraints reads as fast as before them
#[inline(never)]
fn allows_string(constraints: &Constraints, text: &str) -> bool {
    constraints.check_string(text).is_ok()
}

#[inline(never)]
fn allows_constrained_integer(constraints: &Constraints, integer: i128) -> bool {
    constraints.check_integer(integer).is_ok()
}

#[inline(never)]
fn allows_constrained_number(constraints: &Constraints, number: f64) -> bool {
    constraints.check_number(number).is_ok()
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

    // serde_json reads `{"Variant": null}` as a unit variant too, where the schema holds only its name;
    // an enum under any value is left to validation, as its variant's content would be read unguided
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.guide.target() {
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
        if !self.guide.allows_float(value) {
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
        let (target, constraints) = self.guide.constrained();
        let lengths = lengths(constraints);
        let items = match target {
            Target::Unchecked => &ANY,
            // a set's length counts its items told apart, so it holds at least as many as sent only when that least is 1
            Target::Items { distinct: true, .. }
                if lengths.0.is_some_and(|minimum| minimum > 1) =>
            {
                return refused();
            }
            Target::Items { items, .. } => items,
            _ => return refused(),
        };
        let items = Items::new(self.guide.inside(items), sequence);
        if lengths == (None, None) {
            return self.visitor.visit_seq(items);
        }
        let mut counted = Counted::new(items);
        let value = self.visitor.visit_seq(&mut counted)?;
        counted.finish(lengths)?;
        Ok(value)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let (target, constraints) = self.guide.constrained();
        let values = match target {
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
        let lengths = lengths(constraints);
        let mut values = Values::new(self.guide.inside(values), map);
        if lengths == (None, None) {
            return self.visitor.visit_map(values);
        }
        let value = self.visitor.visit_map(&mut values)?;
        values.finish(lengths)?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests;
