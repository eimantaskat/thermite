use super::{Constraints, allows_string};
use crate::schema::date_time::{Date, DateTime, Time};
use crate::schema::{Field, IntegerRange, Offset, Schema, uuid};

// what the schema makes of a value, a reference followed to its model
pub(super) enum Target<'schema> {
    // any value, or a reference to no model, which validation passes unchecked too
    Unchecked,
    Text(TextKind<'schema>),
    Integer(Option<IntegerRange>),
    Number,
    Boolean,
    // the items of a list, or of a set, whose length counts the items told apart
    Items {
        items: &'schema Schema,
        distinct: bool,
    },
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
pub(super) enum TextKind<'schema> {
    Plain,
    Enumeration(&'schema [String]),
    Date,
    Time,
    DateTime(Offset),
    Uuid,
}

impl TextKind<'_> {
    // what validation reads from text of this kind, so a decoder can't take what validation refuses;
    // validation checks a string's constraints, and the schema allows none on text of another kind
    pub(super) fn allows(self, text: &str, constraints: Option<&Constraints>) -> bool {
        match self {
            Self::Plain => constraints.is_none_or(|constraints| allows_string(constraints, text)),
            Self::Enumeration(values) => values.iter().any(|value| value == text),
            Self::Date => Date::parse(text).is_ok(),
            Self::Time => matches!(Time::parse(text), Ok((_, None))),
            Self::DateTime(offset) => DateTime::parse(text)
                .is_ok_and(|parsed| parsed.has_offset() == matches!(offset, Offset::Required)),
            Self::Uuid => uuid::parse(text).is_ok(),
        }
    }
}
