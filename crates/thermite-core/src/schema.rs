mod coerce;
mod date_time;
mod json_schema;
mod uuid;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Number, Value};

use crate::route_error::SchemaProblem;
use crate::validation::Location;

pub(crate) use json_schema::{Components, JsonSchema, NameConflict, entries, title};

/// The shape of a value, which validation checks and coerces against and the docs show as JSON Schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema(Kind);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    String,
    // without a range, any integer an i64 holds
    Integer(Option<IntegerRange>),
    Number,
    Boolean,
    Array(Box<Schema>),
    // a list whose items are told apart, which the docs mark as unique
    Set(Box<Schema>),
    // an object with any keys, each holding a value of the schema
    Map(Box<Schema>),
    // a named object is a model, documented once and referenced by name
    Object {
        name: Option<String>,
        fields: Vec<Field>,
    },
    // a model repeated inside itself, standing for the nearest enclosing model of that name
    Reference(String),
    // one of a few strings, documented once by name like a model
    Enumeration {
        name: String,
        values: Vec<String>,
    },
    Date,
    Time,
    DateTime(Offset),
    Uuid,
    // any JSON value, like pydantic's Any
    Any,
    // an uploaded file, which only a form can hold
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntegerRange {
    minimum: i128,
    maximum: i128,
}

// whether a date and time carries its offset from UTC
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offset {
    Required,
    Refused,
}

impl Schema {
    /// A string.
    #[must_use]
    pub fn string() -> Self {
        Self(Kind::String)
    }

    /// An integer; in a parameter or form field, text such as `"42"` is coerced to one.
    #[must_use]
    pub fn integer() -> Self {
        Self(Kind::Integer(None))
    }

    /// An integer from `minimum` to `maximum`, both included, such as the range of a `u8`.
    ///
    /// A value outside the range fails as pydantic's `ge` and `le` constraints do, and the docs
    /// show the range as `minimum` and `maximum`. With `minimum` above `maximum` no value passes.
    /// Both bounds are clamped to `i64::MIN..=u64::MAX`, the integers a JSON number holds here.
    #[must_use]
    pub fn integer_between(minimum: i128, maximum: i128) -> Self {
        let clamp = |bound: i128| bound.clamp(i128::from(i64::MIN), i128::from(u64::MAX));
        Self(Kind::Integer(Some(IntegerRange {
            minimum: clamp(minimum),
            maximum: clamp(maximum),
        })))
    }

    /// A number, integer or not.
    #[must_use]
    pub fn number() -> Self {
        Self(Kind::Number)
    }

    /// A boolean; in a parameter or form field, pydantic's words such as `"yes"` and `"off"` are coerced to one.
    #[must_use]
    pub fn boolean() -> Self {
        Self(Kind::Boolean)
    }

    /// A list whose items are all `items`.
    #[must_use]
    pub fn array(items: Schema) -> Self {
        Self(Kind::Array(Box::new(items)))
    }

    /// A list whose items are all `items`, like pydantic's `set`; the docs mark its items as unique.
    #[must_use]
    pub fn set(items: Schema) -> Self {
        Self(Kind::Set(Box::new(items)))
    }

    /// An object whose keys are any strings and whose values are all `values`, like pydantic's `dict[str, ...]`.
    #[must_use]
    pub fn map(values: Schema) -> Self {
        Self(Kind::Map(Box::new(values)))
    }

    /// One of the strings `values`, like a pydantic `str` enum, documented once in the docs' components under `name`.
    #[must_use]
    pub fn enumeration(
        name: impl Into<String>,
        values: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self(Kind::Enumeration {
            name: name.into(),
            values: values.into_iter().map(Into::into).collect(),
        })
    }

    /// A date written `YYYY-MM-DD`, like pydantic's `date`.
    #[must_use]
    pub fn date() -> Self {
        Self(Kind::Date)
    }

    /// A time of day without an offset, written `HH:MM[:SS[.ffffff]]`, like pydantic's `time`.
    ///
    /// Validation writes it out in full, as `HH:MM:SS`, with the fraction when there is one.
    #[must_use]
    pub fn time() -> Self {
        Self(Kind::Time)
    }

    /// A date and time with its offset from UTC, like pydantic's `AwareDatetime`.
    ///
    /// It is read from ISO 8601 text, such as `2032-04-23T10:20:30+02:00`, or from a Unix
    /// timestamp in seconds, or in milliseconds when it is too large for seconds, as pydantic
    /// reads one. Validation writes it out as RFC 3339, with `Z` for UTC.
    #[must_use]
    pub fn date_time() -> Self {
        Self(Kind::DateTime(Offset::Required))
    }

    /// A date and time without an offset, like pydantic's `NaiveDatetime`, written out as `YYYY-MM-DDTHH:MM:SS`.
    #[must_use]
    pub fn naive_date_time() -> Self {
        Self(Kind::DateTime(Offset::Refused))
    }

    /// A UUID, read in any form pydantic reads one and written out hyphenated in lowercase.
    #[must_use]
    pub fn uuid() -> Self {
        Self(Kind::Uuid)
    }

    /// An object with `fields`, shown inline in the docs.
    #[must_use]
    pub fn object(fields: impl IntoIterator<Item = Field>) -> Self {
        Self(Kind::Object {
            name: None,
            fields: fields.into_iter().collect(),
        })
    }

    /// An object named `name`, documented once in the docs' components and referred to by name.
    #[must_use]
    pub fn model(name: impl Into<String>, fields: impl IntoIterator<Item = Field>) -> Self {
        Self(Kind::Object {
            name: Some(name.into()),
            fields: fields.into_iter().collect(),
        })
    }

    /// The nearest enclosing model called `name`, for a model that holds itself, such as a tree.
    #[must_use]
    pub fn reference(name: impl Into<String>) -> Self {
        Self(Kind::Reference(name.into()))
    }

    /// Any JSON value, like pydantic's `Any`.
    #[must_use]
    pub fn any() -> Self {
        Self(Kind::Any)
    }

    /// An uploaded file, which only a form body can hold.
    #[must_use]
    pub fn file() -> Self {
        Self(Kind::File)
    }

    pub(crate) fn is_scalar(&self) -> bool {
        !matches!(
            self.0,
            Kind::Array(_)
                | Kind::Set(_)
                | Kind::Map(_)
                | Kind::Object { .. }
                | Kind::Reference(_)
                | Kind::File
        )
    }

    // a set is sent as a list too, so wherever a list's items are read, a set's are
    fn list_items(&self) -> Option<&Schema> {
        match &self.0 {
            Kind::Array(items) | Kind::Set(items) => Some(items),
            _ => None,
        }
    }

    // a form field holds text or files, one or a list of them
    pub(crate) fn is_form_field(&self) -> bool {
        let one = self.list_items().unwrap_or(self);
        one.is_scalar() || one.0 == Kind::File
    }

    // a field read as files, where a part sent without a filename stands for none
    pub(crate) fn takes_files(&self) -> bool {
        self.list_items().unwrap_or(self).0 == Kind::File
    }

    pub(crate) fn contains_file(&self) -> bool {
        match &self.0 {
            Kind::File => true,
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) => items.contains_file(),
            Kind::Object { fields, .. } => fields.iter().any(|field| field.schema.contains_file()),
            _ => false,
        }
    }

    pub(crate) fn is_scalar_or_list_of_scalars(&self) -> bool {
        self.list_items().unwrap_or(self).is_scalar()
    }

    // responses are never validated, but a wrong schema would still describe them wrongly
    pub(crate) fn problem(&self) -> Option<SchemaProblem> {
        if let Some(name) = self.duplicate_field() {
            return Some(SchemaProblem::DuplicateField {
                name: name.to_owned(),
            });
        }
        if let Some(name) = self.conflicting_model_name() {
            return Some(SchemaProblem::ModelNameConflict {
                name: name.to_owned(),
            });
        }
        // before the defaults, which an unresolved reference would let through unchecked
        if let Some(name) = self.unresolved_reference() {
            return Some(SchemaProblem::UnresolvedReference {
                name: name.to_owned(),
            });
        }
        self.invalid_default()
            .map(|name| SchemaProblem::InvalidDefault {
                name: name.to_owned(),
            })
    }

    pub(crate) fn duplicate_field(&self) -> Option<&str> {
        match &self.0 {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) => items.duplicate_field(),
            Kind::Object { fields, .. } => {
                let mut seen = HashSet::new();
                fields
                    .iter()
                    .find(|field| !seen.insert(field.name()))
                    .map(Field::name)
                    .or_else(|| {
                        fields
                            .iter()
                            .find_map(|field| field.schema.duplicate_field())
                    })
            }
            _ => None,
        }
    }

    // a reference names its model only by name, so one body may hold one model per name
    pub(crate) fn conflicting_model_name(&self) -> Option<&str> {
        self.conflicting_model_name_among(&mut HashMap::new())
    }

    fn conflicting_model_name_among<'schema>(
        &'schema self,
        seen: &mut HashMap<&'schema str, &'schema Schema>,
    ) -> Option<&'schema str> {
        match &self.0 {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) => {
                items.conflicting_model_name_among(seen)
            }
            Kind::Enumeration { name, .. } => seen
                .insert(name, self)
                .and_then(|known| (known != self).then_some(name.as_str())),
            Kind::Object { name, fields } => {
                if let Some(name) = name {
                    // a model seen before had its fields walked then
                    if let Some(known) = seen.insert(name, self) {
                        return (known != self).then_some(name.as_str());
                    }
                }
                fields
                    .iter()
                    .find_map(|field| field.schema.conflicting_model_name_among(seen))
            }
            _ => None,
        }
    }

    pub(crate) fn unresolved_reference(&self) -> Option<&str> {
        self.unresolved_reference_within(&Models::default())
    }

    fn unresolved_reference_within(&self, models: &Models<'_>) -> Option<&str> {
        match &self.0 {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) => {
                items.unresolved_reference_within(models)
            }
            Kind::Object { name, fields } => {
                let models = models.within(name.as_deref(), fields);
                fields
                    .iter()
                    .find_map(|field| field.schema.unresolved_reference_within(&models))
            }
            Kind::Reference(name) if models.find(name).is_none() => Some(name),
            _ => None,
        }
    }

    pub(crate) fn invalid_default(&self) -> Option<&str> {
        self.invalid_default_within(&Models::default())
    }

    fn invalid_default_within(&self, models: &Models<'_>) -> Option<&str> {
        match &self.0 {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) => {
                items.invalid_default_within(models)
            }
            Kind::Object { name, fields } => {
                let models = models.within(name.as_deref(), fields);
                fields
                    .iter()
                    .find_map(|field| field.invalid_default_within(&models))
            }
            _ => None,
        }
    }

    pub(crate) fn is_array(&self) -> bool {
        self.list_items().is_some()
    }

    pub(crate) fn fields(&self) -> Option<&[Field]> {
        match &self.0 {
            Kind::Object { fields, .. } => Some(fields),
            _ => None,
        }
    }
}

/// A named value of an object or a parameter: its schema, and whether it is required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    // shared with the arguments of every request instead of copied into them
    name: Arc<str>,
    schema: Schema,
    presence: Presence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Presence {
    Required,
    // like `x: int | None = None`: may be missing or null
    Optional,
    Default(Value),
}

impl Field {
    /// A required field.
    #[must_use]
    pub fn new(name: impl Into<String>, schema: Schema) -> Self {
        Self {
            name: name.into().into(),
            schema,
            presence: Presence::Required,
        }
    }

    /// Makes the field optional: it may be missing or null, like `x: int | None = None`.
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.presence = Presence::Optional;
        self
    }

    /// Gives the field a default, used when it is missing.
    ///
    /// The default must be a valid value of the field's schema, or adding the route fails
    /// with [`RouteError::InvalidDefault`](crate::RouteError::InvalidDefault).
    #[must_use]
    pub fn with_default(mut self, value: impl Into<Value>) -> Self {
        self.presence = Presence::Default(value.into());
        self
    }

    /// Renames the field, as serde's `rename` does.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into().into();
        self
    }

    /// The field's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn shared_name(&self) -> &Arc<str> {
        &self.name
    }

    pub(crate) fn schema(&self) -> &Schema {
        &self.schema
    }

    pub(crate) fn is_required(&self) -> bool {
        self.presence == Presence::Required
    }

    pub(crate) fn invalid_default(&self) -> Option<&str> {
        self.invalid_default_within(&Models::default())
    }

    // a default skips validation on its way to serde, so it must already be what validation returns
    fn invalid_default_within(&self, models: &Models<'_>) -> Option<&str> {
        if let Presence::Default(default) = &self.presence
            && !self
                .schema
                .validate_within(default.clone(), &Location::root("default"), models)
                .is_ok_and(|validated| validated == *default)
        {
            return Some(&self.name);
        }
        self.schema.invalid_default_within(models)
    }

    pub(crate) fn matches_ignoring_name(&self, other: &Field) -> bool {
        self.schema == other.schema && self.presence == other.presence
    }
}

// only given integers within i64 or u64, which every JSON number here holds, so it is never null
fn json_integer(integer: i128) -> Value {
    Number::from_i128(integer).map_or(Value::Null, Value::Number)
}

// the models a value sits in, innermost first, so that a reference finds the model it repeats
#[derive(Debug, Clone, Copy, Default)]
struct Models<'schema> {
    // None for an object without a name, which no reference can stand for
    innermost: Option<(&'schema str, &'schema [Field])>,
    outer: Option<&'schema Models<'schema>>,
}

impl<'schema> Models<'schema> {
    fn within(&'schema self, name: Option<&'schema str>, fields: &'schema [Field]) -> Self {
        Self {
            innermost: name.map(|name| (name, fields)),
            outer: Some(self),
        }
    }

    fn find(&self, name: &str) -> Option<&'schema [Field]> {
        let mut models = Some(self);
        while let Some(current) = models {
            if let Some((model, fields)) = current.innermost
                && model == name
            {
                return Some(fields);
            }
            models = current.outer;
        }
        None
    }
}
