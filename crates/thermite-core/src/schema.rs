mod coerce;
mod constraints;
mod date_time;
mod echo;
mod guided;
#[cfg(feature = "openapi")]
mod json_schema;
mod pattern;
mod problem;
mod uuid;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Number, Value};

use crate::validation::{ErrorReport, Location};

use coerce::Context;
pub(crate) use coerce::Source;
use constraints::Constraints;
#[cfg(feature = "server")]
pub(crate) use echo::echo_unknown;
use pattern::Pattern;

pub use constraints::Limit;
#[cfg(feature = "openapi")]
pub(crate) use json_schema::{Components, JsonSchema, NameConflict, entries, title};
pub use problem::SchemaProblem;

/// The shape of a value, which validation checks and coerces against and the docs show as JSON Schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    kind: Kind,
    // boxed, since most schemas have none and are walked on every request
    constraints: Option<Box<Constraints>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    String(Text),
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
    // null, or a value of the schema inside, which is never nullable itself
    Nullable(Box<Schema>),
    // one of a few strings, documented once by name like a model
    Enumeration {
        name: String,
        values: Vec<String>,
    },
    Date,
    Time,
    DateTime(Offset),
    Uuid,
    // any JSON value
    Any,
    // an uploaded file, which only a form can hold
    File,
}

/// What an object does with a key none of its fields has, set with [`Schema::unknown_fields`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnknownFields {
    /// The key is dropped.
    #[default]
    Ignore,
    /// The key fails with `extra_forbidden`.
    Forbid,
    /// The key fails as with `Forbid`, and the route's [`BodyDecoder`](crate::BodyDecoder) refuses it too.
    ///
    /// A JSON body then keeps a decoder that doesn't [check the schema](crate::BodyDecoder::checks_schema),
    /// which `Forbid` alone gives up so that validation can refuse the key, and `Ignore` gives up
    /// so that validation can refuse a repeated one. Set it
    /// only when the decoder refuses every key such an object does not declare, and a field
    /// sent twice, as serde does with `#[serde(deny_unknown_fields)]`; otherwise a decoded body
    /// lets them through.
    DecoderForbids,
    /// The object doesn't say, as a model only ever sent need not: shown and read as with `Ignore`
    /// where unknown fields are never refused, in a response or from the path, headers or cookies.
    ///
    /// Read from a body, a form or a query, even inside another object, it makes adding the route
    /// fail with [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen),
    /// so dropping fields a client sends is always chosen.
    NotChosen,
}

impl UnknownFields {
    pub(crate) fn forbids(self) -> bool {
        match self {
            Self::Ignore | Self::NotChosen => false,
            Self::Forbid | Self::DecoderForbids => true,
        }
    }
}

// what the docs say a string holds; validation treats them alike
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text {
    Plain,
    Password,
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
    fn of(kind: Kind) -> Self {
        Self {
            kind,
            constraints: None,
        }
    }

    /// A string.
    #[must_use]
    pub fn string() -> Self {
        Self::of(Kind::String(Text::Plain))
    }

    /// A string the docs mark as a password, with `"format": "password"`, so Swagger UI hides what is typed; validated as any string, and echoed in a 422 as `"**********"`.
    #[must_use]
    pub fn password() -> Self {
        Self::of(Kind::String(Text::Password))
    }

    /// This string schema as a [password](Self::password), keeping its constraints.
    ///
    /// A [nullable](Self::nullable) string becomes a nullable password. On a schema that is
    /// not a string, adding the route fails with
    /// [`RouteError::InvalidConstraint`](crate::RouteError::InvalidConstraint).
    ///
    /// ```
    /// use thermite_core::Schema;
    ///
    /// let secret = Schema::string().min_length(8).into_password();
    /// assert_eq!(secret, Schema::password().min_length(8));
    /// ```
    #[must_use]
    pub fn into_password(mut self) -> Self {
        self.mark_password();
        self
    }

    fn mark_password(&mut self) {
        match &mut self.kind {
            Kind::String(text) => *text = Text::Password,
            Kind::Nullable(inner) => inner.mark_password(),
            _ => self.constraints_mut().misplaced_password = true,
        }
    }

    /// An integer: a whole JSON number in a body, or text written as JSON writes one, such as
    /// `42` or `-7`, in a parameter or form field.
    #[must_use]
    pub fn integer() -> Self {
        Self::of(Kind::Integer(None))
    }

    /// An integer from `minimum` to `maximum`, both included, such as the range of a `u8`.
    ///
    /// A value outside the range fails as the `ge` and `le` constraints do, and the docs
    /// show the range as `minimum` and `maximum`. With `minimum` above `maximum` no value passes.
    /// Both bounds are clamped to `i64::MIN..=u64::MAX`, the integers a JSON number holds here.
    #[must_use]
    pub fn integer_between(minimum: i128, maximum: i128) -> Self {
        let clamp = |bound: i128| bound.clamp(i128::from(i64::MIN), i128::from(u64::MAX));
        Self::of(Kind::Integer(Some(IntegerRange {
            minimum: clamp(minimum),
            maximum: clamp(maximum),
        })))
    }

    /// A number, integer or not: a JSON number in a body, or text written as JSON writes one,
    /// such as `2.5e1`, in a parameter or form field.
    #[must_use]
    pub fn number() -> Self {
        Self::of(Kind::Number)
    }

    /// A boolean: `true` or `false` in a body, and also `1` or `0` in a parameter or form field.
    #[must_use]
    pub fn boolean() -> Self {
        Self::of(Kind::Boolean)
    }

    /// A list whose items are all `items`.
    #[must_use]
    pub fn array(items: Schema) -> Self {
        Self::of(Kind::Array(Box::new(items)))
    }

    /// A list whose items are all `items`, without repeats; the docs mark its items as unique.
    #[must_use]
    pub fn set(items: Schema) -> Self {
        Self::of(Kind::Set(Box::new(items)))
    }

    /// An object whose keys are any strings and whose values are all `values`.
    #[must_use]
    pub fn map(values: Schema) -> Self {
        Self::of(Kind::Map(Box::new(values)))
    }

    /// One of the strings `values`, documented once in the docs' components under `name`.
    #[must_use]
    pub fn enumeration(
        name: impl Into<String>,
        values: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self::of(Kind::Enumeration {
            name: name.into(),
            values: values.into_iter().map(Into::into).collect(),
        })
    }

    /// A date written `YYYY-MM-DD`.
    #[must_use]
    pub fn date() -> Self {
        Self::of(Kind::Date)
    }

    /// A time of day without an offset, written `HH:MM:SS[.ffffff]` as RFC 3339 does.
    ///
    /// Validation writes it out in full, as `HH:MM:SS`, with the fraction when there is one.
    #[must_use]
    pub fn time() -> Self {
        Self::of(Kind::Time)
    }

    /// A date and time with its offset from UTC.
    ///
    /// It is read from RFC 3339 text, such as `2032-04-23T10:20:30+02:00`, and written out the
    /// same way, with `Z` for UTC.
    #[must_use]
    pub fn date_time() -> Self {
        Self::of(Kind::DateTime(Offset::Required))
    }

    /// A date and time without an offset, read and written as `YYYY-MM-DDTHH:MM:SS[.ffffff]`.
    #[must_use]
    pub fn naive_date_time() -> Self {
        Self::of(Kind::DateTime(Offset::Refused))
    }

    /// A UUID, read hyphenated, bare or in braces or after `urn:uuid:`, or as 32 hex digits bare
    /// only, and written out hyphenated in lowercase.
    #[must_use]
    pub fn uuid() -> Self {
        Self::of(Kind::Uuid)
    }

    /// An object with `fields`, shown inline in the docs.
    #[must_use]
    pub fn object(fields: impl IntoIterator<Item = Field>) -> Self {
        Self::of(Kind::Object {
            name: None,
            fields: fields.into_iter().collect(),
        })
    }

    /// An object named `name`, documented once in the docs' components and referred to by name.
    #[must_use]
    pub fn model(name: impl Into<String>, fields: impl IntoIterator<Item = Field>) -> Self {
        Self::of(Kind::Object {
            name: Some(name.into()),
            fields: fields.into_iter().collect(),
        })
    }

    /// The nearest enclosing model called `name`, for a model that holds itself, such as a tree.
    #[must_use]
    pub fn reference(name: impl Into<String>) -> Self {
        Self::of(Kind::Reference(name.into()))
    }

    /// Null, or a value of `inner`: the schema of a Rust `Option`, shown in the docs as `anyOf` the inner schema and `null`.
    ///
    /// A value that is not null is validated against `inner`, and a failure reports `inner`'s
    /// errors only, since saying that null would also have done adds nothing a client can act
    /// on. Making a nullable schema nullable again leaves it as it is, and so does making
    /// [`any`](Self::any) nullable, as any value already includes null.
    ///
    /// Only JSON holds null, so a parameter or a form field with a nullable schema, which could
    /// never be null, fails when the route is added with
    /// [`RouteError::UnsupportedParameterType`](crate::RouteError::UnsupportedParameterType) or
    /// [`RouteError::UnsupportedFormFieldType`](crate::RouteError::UnsupportedFormFieldType);
    /// a parameter that may be left out is an [`optional`](Field::optional) field instead.
    /// Constraints go on `inner`: set on the nullable schema, they fail with
    /// [`RouteError::InvalidConstraint`](crate::RouteError::InvalidConstraint).
    ///
    /// ```
    /// use thermite_core::Schema;
    ///
    /// let rating = Schema::nullable(Schema::integer().greater_than_or_equal(1));
    /// assert_eq!(Schema::nullable(rating.clone()), rating);
    /// ```
    #[must_use]
    pub fn nullable(inner: Schema) -> Self {
        if inner.is_nullable() || inner.kind == Kind::Any {
            return inner;
        }
        Self::of(Kind::Nullable(Box::new(inner)))
    }

    /// Any JSON value.
    #[must_use]
    pub fn any() -> Self {
        Self::of(Kind::Any)
    }

    /// An uploaded file, which only a form body can hold.
    ///
    /// Without the `multipart` feature, which reads files, adding a route whose form has one
    /// fails with [`RouteError::FileNeedsMultipart`](crate::RouteError::FileNeedsMultipart).
    #[must_use]
    pub fn file() -> Self {
        Self::of(Kind::File)
    }

    /// Requires a value greater than `limit`; for integers and numbers.
    ///
    /// A value that is not fails with `greater_than`, and the docs show the limit as
    /// `exclusiveMinimum`. On an integer the limit must be a whole number, or adding the route
    /// fails with [`RouteError::InvalidConstraint`](crate::RouteError::InvalidConstraint), as it
    /// does for any constraint on a type it does not apply to.
    ///
    /// ```
    /// use thermite_core::Schema;
    ///
    /// let quantity = Schema::integer().greater_than(0).less_than_or_equal(100);
    /// let price = Schema::number().greater_than(0.0).multiple_of(0.01);
    /// ```
    #[must_use]
    pub fn greater_than(mut self, limit: impl Into<Limit>) -> Self {
        self.constraints_mut().greater_than = Some(limit.into());
        self
    }

    /// Requires a value greater than or equal to `limit`, shown as `minimum`.
    ///
    /// On an integer of a narrower range, such as a `u8`'s, the stricter of the two is shown.
    #[must_use]
    pub fn greater_than_or_equal(mut self, limit: impl Into<Limit>) -> Self {
        self.constraints_mut().greater_than_or_equal = Some(limit.into());
        self
    }

    /// Requires a value less than `limit`, shown as `exclusiveMaximum`.
    #[must_use]
    pub fn less_than(mut self, limit: impl Into<Limit>) -> Self {
        self.constraints_mut().less_than = Some(limit.into());
        self
    }

    /// Requires a value less than or equal to `limit`, shown as `maximum`.
    ///
    /// On an integer of a narrower range, such as a `u8`'s, the stricter of the two is shown.
    #[must_use]
    pub fn less_than_or_equal(mut self, limit: impl Into<Limit>) -> Self {
        self.constraints_mut().less_than_or_equal = Some(limit.into());
        self
    }

    /// Requires a multiple of `divisor`, shown as `multipleOf`.
    ///
    /// A number passes when it is within `1e-9` of a multiple, so `0.3` is a
    /// multiple of `0.1`. The divisor must be greater than 0.
    #[must_use]
    pub fn multiple_of(mut self, divisor: impl Into<Limit>) -> Self {
        self.constraints_mut().multiple_of = Some(divisor.into());
        self
    }

    /// Requires at least `length` characters of a string, or items of a list, set or map.
    ///
    /// A string's length counts characters, not bytes. A set counts its items once each, after
    /// they are validated, so `["a", "a"]` is one item.
    #[must_use]
    pub fn min_length(mut self, length: usize) -> Self {
        self.constraints_mut().min_length = Some(length);
        self
    }

    /// Allows at most `length` characters of a string, or items of a list, set or map.
    #[must_use]
    pub fn max_length(mut self, length: usize) -> Self {
        self.constraints_mut().max_length = Some(length);
        self
    }

    /// Requires a string matching the regular expression `pattern`.
    ///
    /// The pattern is searched for anywhere in the string, so `^` and `$` anchor it to the whole.
    /// Its syntax is the [regex](https://docs.rs/regex) crate's, which matches in time linear in the input.
    /// A pattern that does not compile, or any pattern without the `regex` feature, fails when
    /// the route is added. It replaces an [`exact`](Self::exact) set before.
    #[must_use]
    pub fn pattern(mut self, pattern: impl Into<String>) -> Self {
        self.constraints_mut().pattern = Some(Pattern::new(pattern.into()));
        self
    }

    /// Requires a string equal to `text`, written as the [`pattern`](Self::pattern) `^text$` with `text` escaped.
    ///
    /// The docs and a failure's `string_pattern_mismatch` show that pattern, but no regular expression is compiled, so it needs no
    /// `regex` feature. It replaces a pattern set before.
    ///
    /// ```
    /// use thermite_core::Schema;
    ///
    /// assert_eq!(Schema::string().exact("password"), Schema::string().pattern("^password$"));
    /// ```
    #[must_use]
    pub fn exact(mut self, text: impl Into<String>) -> Self {
        self.constraints_mut().pattern = Some(Pattern::exact(text.into()));
        self
    }

    /// What an object does with a key none of its fields has: ignored unless set.
    ///
    /// With [`UnknownFields::Forbid`] or [`UnknownFields::DecoderForbids`] each such key fails
    /// with `extra_forbidden`, after the fields' own errors, and the docs show the object with
    /// `"additionalProperties": false`. [`UnknownFields::Ignore`] is the default, so setting it
    /// leaves the schema as it was. Forbidding applies to objects and models only; on another
    /// schema adding the route fails with
    /// [`RouteError::InvalidConstraint`](crate::RouteError::InvalidConstraint).
    ///
    /// ```
    /// use thermite_core::{Field, Schema, UnknownFields};
    ///
    /// let login = Schema::model("Login", [Field::new("username", Schema::string())])
    ///     .unknown_fields(UnknownFields::Forbid);
    /// ```
    #[must_use]
    pub fn unknown_fields(mut self, unknown_fields: UnknownFields) -> Self {
        match unknown_fields {
            // stored as unset, so the schema equals one never set
            UnknownFields::Ignore => {
                if let Some(constraints) = self.constraints.as_deref_mut() {
                    constraints.unknown_fields = None;
                    if *constraints == Constraints::default() {
                        self.constraints = None;
                    }
                }
            }
            UnknownFields::Forbid | UnknownFields::DecoderForbids | UnknownFields::NotChosen => {
                self.constraints_mut().unknown_fields = Some(unknown_fields);
            }
        }
        self
    }

    pub(crate) fn on_unknown_fields(&self) -> UnknownFields {
        self.constraints
            .as_deref()
            .and_then(|constraints| constraints.unknown_fields)
            .unwrap_or_default()
    }

    fn constraints_mut(&mut self) -> &mut Constraints {
        self.constraints.get_or_insert_default()
    }

    pub(crate) fn is_scalar(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Array(_)
                | Kind::Set(_)
                | Kind::Map(_)
                | Kind::Object { .. }
                | Kind::Reference(_)
                | Kind::Nullable(_)
                | Kind::File
        )
    }

    pub(crate) fn is_nullable(&self) -> bool {
        matches!(self.kind, Kind::Nullable(_))
    }

    // a set is sent as a list too, so wherever a list's items are read, a set's are
    fn list_items(&self) -> Option<&Schema> {
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) => Some(items),
            _ => None,
        }
    }

    // a form field holds text or files, one or a list of them
    pub(crate) fn is_form_field(&self) -> bool {
        let one = self.list_items().unwrap_or(self);
        one.is_scalar() || one.kind == Kind::File
    }

    // a field read as files, where a part sent without a filename stands for none
    pub(crate) fn takes_files(&self) -> bool {
        self.list_items().unwrap_or(self).kind == Kind::File
    }

    pub(crate) fn contains_file(&self) -> bool {
        match &self.kind {
            Kind::File => true,
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.contains_file()
            }
            Kind::Object { fields, .. } => fields.iter().any(|field| field.schema.contains_file()),
            _ => false,
        }
    }

    pub(crate) fn is_scalar_or_list_of_scalars(&self) -> bool {
        self.list_items().unwrap_or(self).is_scalar()
    }

    // the name, which an object built without one lacks, of the first object, this one or one inside it, that doesn't say what it does with unknown fields
    pub(crate) fn not_choosing_unknown_fields(&self) -> Option<&Option<String>> {
        match &self.kind {
            Kind::Object { name, .. } if self.on_unknown_fields() == UnknownFields::NotChosen => {
                Some(name)
            }
            Kind::Object { fields, .. } => fields
                .iter()
                .find_map(|field| field.schema.not_choosing_unknown_fields()),
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.not_choosing_unknown_fields()
            }
            _ => None,
        }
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
        // before the defaults too, which are validated against the constraints
        if let Some(reason) = self.invalid_constraint(None) {
            return Some(SchemaProblem::InvalidConstraint { reason });
        }
        self.invalid_default()
            .map(|name| SchemaProblem::InvalidDefault {
                name: name.to_owned(),
            })
    }

    // `field` is the name of the field holding the schema, for the message
    pub(crate) fn invalid_constraint(&self, field: Option<&str>) -> Option<String> {
        if let Some(problem) = self
            .constraints
            .as_deref()
            .and_then(|constraints| constraints.problem(&self.kind))
        {
            return Some(problem.describe(field));
        }
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.invalid_constraint(field)
            }
            Kind::Object { fields, .. } => fields
                .iter()
                .find_map(|field| field.schema.invalid_constraint(Some(field.name()))),
            _ => None,
        }
    }

    // a deserializer that refuses a value of a shape this schema doesn't allow, before the type reads it
    pub(crate) fn guide<'de, D: serde::Deserializer<'de>>(
        &self,
        deserializer: D,
    ) -> impl serde::Deserializer<'de, Error = D::Error> {
        guided::Guided::new(self, deserializer)
    }

    // what a decoder that doesn't check the schema can't vouch for: constraints; dates and times, which serde's date types read more loosely than RFC 3339; and keys serde doesn't check for repeats, those of a map or any value, and those an object ignores
    pub(crate) fn needs_validation(&self) -> bool {
        self.constraints
            .as_deref()
            .is_some_and(Constraints::need_validation)
            || match &self.kind {
                Kind::Array(items) | Kind::Set(items) | Kind::Nullable(items) => {
                    items.needs_validation()
                }
                Kind::Object { fields, .. } => {
                    self.on_unknown_fields() != UnknownFields::DecoderForbids
                        || fields.iter().any(|field| field.schema.needs_validation())
                }
                Kind::Date | Kind::Time | Kind::DateTime(_) | Kind::Map(_) | Kind::Any => true,
                _ => false,
            }
    }

    pub(crate) fn duplicate_field(&self) -> Option<&str> {
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.duplicate_field()
            }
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

    // the name of the first field at any depth that stays out when missing
    pub(crate) fn kept_missing_field(&self) -> Option<&str> {
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.kept_missing_field()
            }
            Kind::Object { fields, .. } => fields.iter().find_map(|field| {
                if field.keeps_missing() {
                    Some(field.name())
                } else {
                    field.schema.kept_missing_field()
                }
            }),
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
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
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
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.unresolved_reference_within(models)
            }
            Kind::Object { name, fields } => {
                let models = models.within(name.as_deref(), self);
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
        match &self.kind {
            Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
                items.invalid_default_within(models)
            }
            Kind::Object { name, fields } => {
                let models = models.within(name.as_deref(), self);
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
        match &self.kind {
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
    Default(Value),
    // may also be null, and the default may be: `x: int | None = None` defaults to null, `x: int | None = 5` to 5
    Nullable(Value),
    // may also be null, and stays out when left out; a default given to it is kept only to be refused
    KeptMissing(Option<Value>),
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
    ///
    /// Together with [`with_default`](Self::with_default), in either order, a missing field
    /// takes the default while null stays null, like `x: int | None = 5`.
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.presence = match self.presence {
            Presence::Required => Presence::Nullable(Value::Null),
            Presence::Default(value) | Presence::Nullable(value) => Presence::Nullable(value),
            kept @ Presence::KeptMissing(_) => kept,
        };
        self
    }

    /// Makes the field one a partial update reads: it may be missing or null, and a missing
    /// field stays out of the validated object instead of becoming null.
    ///
    /// The document shows it as not required and nullable. Only a JSON body can tell a missing
    /// field from null, so adding a route that reads such a field from the query, a header, a
    /// cookie or a form fails with
    /// [`RouteError::UnsupportedParameterType`](crate::RouteError::UnsupportedParameterType) or
    /// [`RouteError::UnsupportedFormFieldType`](crate::RouteError::UnsupportedFormFieldType),
    /// one reading it from the path with
    /// [`RouteError::OptionalPathParameter`](crate::RouteError::OptionalPathParameter),
    /// and one that sends it in a response with
    /// [`RouteError::KeptMissingInResponse`](crate::RouteError::KeptMissingInResponse). A missing
    /// field has nothing to take the place of, so a default given to it, before or after, fails
    /// with [`RouteError::InvalidDefault`](crate::RouteError::InvalidDefault).
    #[must_use]
    pub fn keep_missing(mut self) -> Self {
        self.presence = match self.presence {
            Presence::Required | Presence::Nullable(Value::Null) => Presence::KeptMissing(None),
            Presence::Default(value) | Presence::Nullable(value) => {
                Presence::KeptMissing(Some(value))
            }
            kept @ Presence::KeptMissing(_) => kept,
        };
        self
    }

    /// Gives the field a default, used when it is missing.
    ///
    /// The default must be a valid value of the field's schema, or null for a field that is
    /// also [`optional`](Self::optional), or adding the route fails with
    /// [`RouteError::InvalidDefault`](crate::RouteError::InvalidDefault).
    #[must_use]
    pub fn with_default(mut self, value: impl Into<Value>) -> Self {
        let value = value.into();
        self.presence = match self.presence {
            Presence::Required | Presence::Default(_) => Presence::Default(value),
            Presence::Nullable(_) => Presence::Nullable(value),
            Presence::KeptMissing(_) => Presence::KeptMissing(Some(value)),
        };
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

    pub(crate) fn keeps_missing(&self) -> bool {
        matches!(self.presence, Presence::KeptMissing(_))
    }

    pub(crate) fn invalid_default(&self) -> Option<&str> {
        self.invalid_default_within(&Models::default())
    }

    pub(crate) fn invalid_constraint(&self) -> Option<String> {
        self.schema.invalid_constraint(Some(&self.name))
    }

    // a default skips validation on its way to serde, so it must already be what validation returns
    fn invalid_default_within(&self, models: &Models<'_>) -> Option<&str> {
        let default = match &self.presence {
            Presence::KeptMissing(Some(_)) => return Some(&self.name),
            Presence::Required | Presence::Nullable(Value::Null) | Presence::KeptMissing(None) => {
                None
            }
            Presence::Default(default) | Presence::Nullable(default) => Some(default),
        };
        if let Some(default) = default
            && !self
                .schema
                .validate_within(
                    default.clone(),
                    &Location::root("default"),
                    &Context::with_models(Source::Json, *models, &ErrorReport::new(1, 0)),
                )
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
    innermost: Option<(&'schema str, &'schema Schema)>,
    outer: Option<&'schema Models<'schema>>,
}

impl<'schema> Models<'schema> {
    // `object` is the schema of an object, named `name` when it is a model
    fn within(&'schema self, name: Option<&'schema str>, object: &'schema Schema) -> Self {
        Self {
            innermost: name.map(|name| (name, object)),
            outer: Some(self),
        }
    }

    fn find(&self, name: &str) -> Option<&'schema Schema> {
        let mut models = Some(self);
        while let Some(current) = models {
            if let Some((model, object)) = current.innermost
                && model == name
            {
                return Some(object);
            }
            models = current.outer;
        }
        None
    }
}
