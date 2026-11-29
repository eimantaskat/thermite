use std::collections::HashSet;
use std::mem;

use serde_json::{Map, Number, Value, json};

use super::constraints::{Constraints, too_long, too_short};
use super::date_time::{Date, DateTime, Time};
use super::{
    Field, IntegerRange, Kind, Models, Offset, Presence, Schema, UnknownFields, json_integer, uuid,
};
use crate::upload::is_marker;
use crate::validation::{ErrorKind, Location, ValidationError, collect_all};

pub(crate) type Validated = Result<Value, Vec<ValidationError>>;

// where a value was read: JSON keeps its types, while text from a URL, a header or a form is parsed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Json,
    Text,
}

enum Coerced {
    Unchanged,
    Converted(Value),
}

// why a value failed, before it is placed at a location
pub(super) struct Refusal {
    kind: ErrorKind,
    context: Option<Value>,
}

impl Refusal {
    pub(super) fn with_context(kind: ErrorKind, context: Value) -> Self {
        Self {
            kind,
            context: Some(context),
        }
    }

    // pydantic's parsing errors carry the parser's reason as `error`
    fn because(kind: ErrorKind, reason: impl Into<Value>) -> Self {
        Self::with_context(kind, json!({ "error": reason.into() }))
    }

    fn at(self, location: &Location<'_>, input: Value) -> Vec<ValidationError> {
        let error = ValidationError::new(self.kind, location, input);
        vec![match self.context {
            Some(context) => error.with_context(context),
            None => error,
        }]
    }
}

impl From<ErrorKind> for Refusal {
    fn from(kind: ErrorKind) -> Self {
        Self {
            kind,
            context: None,
        }
    }
}

// unlike pydantic's lax mode, a JSON value keeps its type, and only text from a URL, a header or a form is parsed into numbers and booleans
impl Schema {
    pub(crate) fn validate(
        &self,
        value: Value,
        source: Source,
        location: &Location<'_>,
    ) -> Validated {
        self.validate_within(value, location, &Context::new(source))
    }

    pub(super) fn validate_within(
        &self,
        value: Value,
        location: &Location<'_>,
        context: &Context<'_>,
    ) -> Validated {
        let constraints = self.constraints.as_deref();
        let source = context.source;
        // text holds a list only where a name was sent more than once
        if source == Source::Text && value.is_array() && !self.is_array() {
            return Err(failure(ErrorKind::MultipleValues, location, value));
        }
        let coerced = match &self.kind {
            Kind::String(_) => string(&value, constraints),
            Kind::Integer(range) => integer(&value, source, *range, constraints),
            Kind::Number => number(&value, source, constraints),
            Kind::Boolean => boolean(&value, source).map_err(Refusal::from),
            Kind::Array(items) => return list(items, value, location, context, constraints),
            Kind::Set(items) => return set(items, value, location, context, constraints),
            Kind::Map(values) => return map(values, value, location, context, constraints),
            Kind::Object { name, fields } => {
                let context = context.within(name.as_deref(), self);
                return object(fields, self.on_unknown_fields(), value, location, &context);
            }
            // registering the route rejects a reference without a model, so the value passes through unchecked
            Kind::Reference(name) => match context.models.find(name) {
                Some(model) => return model.validate_within(value, location, context),
                None => Ok(Coerced::Unchanged),
            },
            Kind::Enumeration { values, .. } => enumeration(&value, values),
            Kind::Date => date(&value),
            Kind::Time => time(&value),
            Kind::DateTime(offset) => date_time(&value, *offset),
            Kind::Uuid => uuid(&value),
            Kind::Any => Ok(Coerced::Unchanged),
            Kind::File => return file(value, location),
        };
        match coerced {
            Ok(Coerced::Unchanged) => Ok(value),
            Ok(Coerced::Converted(converted)) => Ok(converted),
            Err(refusal) => Err(refusal.at(location, value)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Context<'schema> {
    source: Source,
    models: Models<'schema>,
}

impl<'schema> Context<'schema> {
    pub(super) fn new(source: Source) -> Self {
        Self {
            source,
            models: Models::default(),
        }
    }

    pub(super) fn with_models(source: Source, models: Models<'schema>) -> Self {
        Self { source, models }
    }

    fn within(&'schema self, name: Option<&'schema str>, object: &'schema Schema) -> Self {
        Self {
            source: self.source,
            models: self.models.within(name, object),
        }
    }
}

impl Field {
    // `container` is what a missing-field error reports as its input, as pydantic reports the whole object
    pub(crate) fn validate(
        &self,
        value: Option<Value>,
        source: Source,
        location: &Location<'_>,
        container: Option<&Value>,
    ) -> Validated {
        self.validate_within(value, location, container, &Context::new(source))
    }

    fn validate_within(
        &self,
        value: Option<Value>,
        location: &Location<'_>,
        container: Option<&Value>,
        context: &Context<'_>,
    ) -> Validated {
        match (value, &self.presence) {
            (None, Presence::Required) => Err(failure(
                ErrorKind::Missing,
                location,
                container.cloned().unwrap_or_default(),
            )),
            (None | Some(Value::Null), Presence::Optional) => Ok(Value::Null),
            (None, Presence::Default(default)) => Ok(default.clone()),
            (Some(value), _) => self.schema.validate_within(value, location, context),
        }
    }
}

fn failure(kind: ErrorKind, location: &Location<'_>, input: Value) -> Vec<ValidationError> {
    vec![ValidationError::new(kind, location, input)]
}

// FastAPI's UploadFile refuses anything but a file, with a message of its own
fn file(value: Value, location: &Location<'_>) -> Validated {
    if is_marker(&value) {
        return Ok(value);
    }
    Err(Refusal::because(ErrorKind::UploadFileType, json!({})).at(location, value))
}

fn string(value: &Value, constraints: Option<&Constraints>) -> Result<Coerced, Refusal> {
    let Value::String(text) = value else {
        return Err(ErrorKind::StringType.into());
    };
    if let Some(constraints) = constraints {
        constraints.check_string(text)?;
    }
    Ok(Coerced::Unchanged)
}

fn integer(
    value: &Value,
    source: Source,
    range: Option<IntegerRange>,
    constraints: Option<&Constraints>,
) -> Result<Coerced, Refusal> {
    let (integer, unchanged) = match value {
        Value::Number(number) => match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(integer), _, _) => (i128::from(integer), true),
            (None, Some(integer), _) => (i128::from(integer), true),
            // serde_json holds an integer past i64 and u64 as a float, as it does a float written past them
            (None, None, Some(float))
                if float.fract() == 0.0
                    && (float <= -(2_f64.powi(63)) || float >= 2_f64.powi(64)) =>
            {
                return Err(ErrorKind::IntParsingSize.into());
            }
            _ => return Err(ErrorKind::IntType.into()),
        },
        Value::String(text) if source == Source::Text => (integer_from_text(text)?, false),
        _ => return Err(ErrorKind::IntType.into()),
    };
    // before the type's own range, so a `u8` with `le=100` reports 100 for 300, as pydantic would
    if let Some(constraints) = constraints {
        constraints.check_integer(integer)?;
    }
    if let Some(IntegerRange { minimum, maximum }) = range {
        if integer < minimum {
            return Err(Refusal::with_context(
                ErrorKind::GreaterThanEqual,
                json!({ "ge": json_integer(minimum) }),
            ));
        }
        if integer > maximum {
            return Err(Refusal::with_context(
                ErrorKind::LessThanEqual,
                json!({ "le": json_integer(maximum) }),
            ));
        }
    } else if i64::try_from(integer).is_err() {
        // only i64, so that every validated integer fits the Rust type a front-end maps it to
        return Err(ErrorKind::IntParsingSize.into());
    }
    if unchanged {
        return Ok(Coerced::Unchanged);
    }
    // within i64 or the clamped range, so it fits a JSON number
    Ok(Coerced::Converted(json_integer(integer)))
}

// text is read with JSON's grammar for numbers, so `4.0`, `+4`, `04` and ` 4` are not the integer 4
fn integer_from_text(text: &str) -> Result<i128, ErrorKind> {
    // serde_json reads a JSON `-0` as a float, which a body refuses as an integer, so text does too
    if text == "-0" || after_integer(text.as_bytes()) != Some(&[]) {
        return Err(ErrorKind::IntParsing);
    }
    text.parse::<i128>().map_err(|_| ErrorKind::IntParsingSize)
}

fn number_from_text(text: &str) -> Result<f64, ErrorKind> {
    let is_number = after_integer(text.as_bytes())
        .and_then(|rest| match rest {
            [b'.', fraction @ ..] => after_some_digits(fraction),
            _ => Some(rest),
        })
        .and_then(|rest| match rest {
            [b'e' | b'E', b'+' | b'-', exponent @ ..] | [b'e' | b'E', exponent @ ..] => {
                after_some_digits(exponent)
            }
            _ => Some(rest),
        })
        .is_some_and(<[u8]>::is_empty);
    if !is_number {
        return Err(ErrorKind::FloatParsing);
    }
    text.parse().map_err(|_| ErrorKind::FloatParsing)
}

// what follows JSON's `-?(0|[1-9][0-9]*)` at the start of `bytes`, if they start with it
fn after_integer(bytes: &[u8]) -> Option<&[u8]> {
    match bytes.strip_prefix(b"-").unwrap_or(bytes) {
        [b'0', rest @ ..] => Some(rest),
        [b'1'..=b'9', rest @ ..] => Some(after_digits(rest)),
        _ => None,
    }
}

fn after_some_digits(bytes: &[u8]) -> Option<&[u8]> {
    let rest = after_digits(bytes);
    (rest.len() < bytes.len()).then_some(rest)
}

fn after_digits(bytes: &[u8]) -> &[u8] {
    let count = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    bytes.split_at(count).1
}

fn number(
    value: &Value,
    source: Source,
    constraints: Option<&Constraints>,
) -> Result<Coerced, Refusal> {
    let float = match value {
        Value::Number(number) => number.as_f64().ok_or(ErrorKind::FloatType)?,
        Value::String(text) if source == Source::Text => number_from_text(text)?,
        _ => return Err(ErrorKind::FloatType.into()),
    };
    // JSON has no NaN or infinity, so serde_json refuses them
    let number = Number::from_f64(float).ok_or(ErrorKind::FiniteNumber)?;
    if let Some(constraints) = constraints {
        constraints.check_number(float)?;
    }
    Ok(Coerced::Converted(Value::Number(number)))
}

fn boolean(value: &Value, source: Source) -> Result<Coerced, ErrorKind> {
    let converted = match value {
        Value::Bool(_) => return Ok(Coerced::Unchanged),
        Value::String(text) if source == Source::Text => match text.as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return Err(ErrorKind::BoolParsing),
        },
        _ => return Err(ErrorKind::BoolType),
    };
    Ok(Coerced::Converted(Value::Bool(converted)))
}

fn enumeration(value: &Value, values: &[String]) -> Result<Coerced, Refusal> {
    if let Value::String(text) = value
        && values.contains(text)
    {
        return Ok(Coerced::Unchanged);
    }
    Err(Refusal::with_context(
        ErrorKind::Enum,
        json!({ "expected": expected(values) }),
    ))
}

// pydantic's list of the values: `'a', 'b' or 'c'`
fn expected(values: &[String]) -> String {
    let quoted: Vec<String> = values.iter().map(|value| format!("'{value}'")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn date(value: &Value) -> Result<Coerced, Refusal> {
    let Value::String(text) = value else {
        return Err(ErrorKind::DateType.into());
    };
    let date =
        Date::parse(text).map_err(|reason| Refusal::because(ErrorKind::DateParsing, reason))?;
    Ok(Coerced::Converted(date.to_string().into()))
}

// a time with an offset has no type without one to go to
fn time(value: &Value) -> Result<Coerced, Refusal> {
    let Value::String(text) = value else {
        return Err(ErrorKind::TimeType.into());
    };
    match Time::parse(text) {
        Ok((time, None)) => Ok(Coerced::Converted(time.to_string().into())),
        Ok((_, Some(_))) => Err(ErrorKind::TimezoneNaive.into()),
        Err(reason) => Err(Refusal::because(ErrorKind::TimeParsing, reason)),
    }
}

fn date_time(value: &Value, offset: Offset) -> Result<Coerced, Refusal> {
    let Value::String(text) = value else {
        return Err(ErrorKind::DatetimeType.into());
    };
    let parsed = DateTime::parse(text)
        .map_err(|reason| Refusal::because(ErrorKind::DatetimeParsing, reason))?;
    match (offset, parsed.has_offset()) {
        (Offset::Required, false) => Err(ErrorKind::TimezoneAware.into()),
        (Offset::Refused, true) => Err(ErrorKind::TimezoneNaive.into()),
        _ => Ok(Coerced::Converted(parsed.to_string().into())),
    }
}

fn uuid(value: &Value) -> Result<Coerced, Refusal> {
    let Value::String(text) = value else {
        return Err(ErrorKind::UuidType.into());
    };
    let uuid =
        uuid::parse(text).map_err(|reason| Refusal::because(ErrorKind::UuidParsing, reason))?;
    Ok(Coerced::Converted(uuid.into()))
}

fn lengths(constraints: Option<&Constraints>) -> (Option<usize>, Option<usize>) {
    constraints.map_or((None, None), |constraints| {
        (constraints.min_length, constraints.max_length)
    })
}

// like pydantic, a list longer than allowed fails before its items are looked at
fn list(
    items: &Schema,
    value: Value,
    location: &Location<'_>,
    context: &Context<'_>,
    constraints: Option<&Constraints>,
) -> Validated {
    let Value::Array(mut elements) = value else {
        return Err(failure(ErrorKind::ListType, location, value));
    };
    let (minimum, maximum) = lengths(constraints);
    let length = elements.len();
    if let Some(maximum) = maximum
        && length > maximum
    {
        return Err(too_long("List", maximum, Some(length)).at(location, Value::Array(elements)));
    }
    // validation never changes the length, but rewrites the items, while an error shows them as sent
    let short = minimum.filter(|&minimum| length < minimum).map(|minimum| {
        (
            too_short("List", minimum, length),
            Value::Array(elements.clone()),
        )
    });
    validate_in_place(
        elements.iter_mut().enumerate(),
        |index, element| items.validate_within(element, &location.index(index), context),
        |_| {},
    )?;
    if let Some((refusal, original)) = short {
        return Err(refusal.at(location, original));
    }
    Ok(Value::Array(elements))
}

// a set counts each validated item once, and passing its limit outweighs any item's error
fn set(
    items: &Schema,
    value: Value,
    location: &Location<'_>,
    context: &Context<'_>,
    constraints: Option<&Constraints>,
) -> Validated {
    let Value::Array(mut elements) = value else {
        return Err(failure(ErrorKind::SetType, location, value));
    };
    let (minimum, maximum) = lengths(constraints);
    // validation rewrites the items, while an error shows them as sent
    let original = (minimum.is_some() || maximum.is_some_and(|maximum| elements.len() > maximum))
        .then(|| Value::Array(elements.clone()));
    let mut distinct = HashSet::new();
    let validated = validate_in_place(
        elements.iter_mut().enumerate(),
        |index, element| items.validate_within(element, &location.index(index), context),
        |element| {
            if original.is_some() {
                distinct.insert(element);
            }
        },
    );
    let Some(original) = original else {
        validated?;
        return Ok(Value::Array(elements));
    };
    let length = distinct.len();
    if let Some(maximum) = maximum
        && length > maximum
    {
        return Err(too_long("Set", maximum, None).at(location, original));
    }
    validated?;
    if let Some(minimum) = minimum
        && length < minimum
    {
        return Err(too_short("Set", minimum, length).at(location, original));
    }
    Ok(Value::Array(elements))
}

// as pydantic 2.14 does, a map counts the values that pass, and passing its limit outweighs their errors
fn map(
    values: &Schema,
    value: Value,
    location: &Location<'_>,
    context: &Context<'_>,
    constraints: Option<&Constraints>,
) -> Validated {
    let Value::Object(mut members) = value else {
        return Err(failure(ErrorKind::DictType, location, value));
    };
    let (minimum, maximum) = lengths(constraints);
    let length = members.len();
    // only a map sent too short or too long can fail its limits, and the error shows it as sent
    let original = (minimum.is_some_and(|minimum| length < minimum)
        || maximum.is_some_and(|maximum| length > maximum))
    .then(|| Value::Object(members.clone()));
    let mut passed = 0;
    let validated = validate_in_place(
        members.iter_mut(),
        |key, member| values.validate_within(member, &location.member(key), context),
        |_| passed += 1,
    );
    let Some(original) = original else {
        validated?;
        return Ok(Value::Object(members));
    };
    if let Some(maximum) = maximum
        && passed > maximum
    {
        return Err(too_long("Dictionary", maximum, None).at(location, original));
    }
    validated?;
    if let Some(minimum) = minimum
        && length < minimum
    {
        return Err(too_short("Dictionary", minimum, length).at(location, original));
    }
    Ok(Value::Object(members))
}

fn object(
    fields: &[Field],
    unknown_fields: UnknownFields,
    value: Value,
    location: &Location<'_>,
    context: &Context<'_>,
) -> Validated {
    let Value::Object(mut members) = value else {
        return Err(failure(ErrorKind::ModelAttributesType, location, value));
    };
    // clients usually send exactly the declared fields in their order, which then need no new map
    if members.len() == fields.len()
        && members
            .keys()
            .zip(fields)
            .all(|(name, field)| name == field.name())
    {
        validate_in_place(
            fields.iter().zip(members.values_mut()),
            |field, member| {
                field.validate_within(Some(member), &location.key(&field.name), None, context)
            },
            |_| {},
        )?;
        return Ok(Value::Object(members));
    }
    // like pydantic, each unknown key is reported after the fields' errors, in the order sent
    let unknown: Vec<ValidationError> = match unknown_fields {
        UnknownFields::Ignore => Vec::new(),
        UnknownFields::Forbid | UnknownFields::DecoderForbids => members
            .iter()
            .filter(|(name, _)| !fields.iter().any(|field| field.name() == name.as_str()))
            .map(|(name, member)| {
                ValidationError::new(
                    ErrorKind::ExtraForbidden,
                    &location.member(name),
                    member.clone(),
                )
            })
            .collect(),
    };
    // fields are moved out below, so keep a copy for the error input only when one is missing
    let original = fields
        .iter()
        .any(|field| field.is_required() && !members.contains_key(field.name()))
        .then(|| Value::Object(members.clone()));
    let validated = collect_all(fields.iter().map(|field| {
        let (name, member) = match members.remove_entry(field.name()) {
            Some((name, member)) => (name, Some(member)),
            None => (field.name().to_owned(), None),
        };
        field
            .validate_within(
                member,
                &location.key(&field.name),
                original.as_ref(),
                context,
            )
            .map(|validated| (name, validated))
    }))
    .map(|entries| Value::Object(entries.into_iter().collect::<Map<_, _>>()));
    if unknown.is_empty() {
        return validated;
    }
    let mut errors = validated.err().unwrap_or_default();
    errors.extend(unknown);
    Err(errors)
}

// collect_all for values validated where they are, each written back over its input and handed to `passed`
fn validate_in_place<'value, Context>(
    slots: impl IntoIterator<Item = (Context, &'value mut Value)>,
    mut validate: impl FnMut(Context, Value) -> Validated,
    mut passed: impl FnMut(&'value Value),
) -> Result<(), Vec<ValidationError>> {
    let mut errors = Vec::new();
    for (context, slot) in slots {
        match validate(context, mem::take(slot)) {
            Ok(validated) => {
                *slot = validated;
                passed(slot);
            }
            Err(mut failures) => errors.append(&mut failures),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn check(schema: &Schema, value: Value) -> Validated {
        schema.validate(value, Source::Json, &Location::root("body"))
    }

    fn check_text(schema: &Schema, value: Value) -> Validated {
        schema.validate(value, Source::Text, &Location::root("query"))
    }

    fn failed(kind: ErrorKind, location: Value, input: Value) -> Validated {
        Err(vec![ValidationError::at(kind, location, input)])
    }

    #[test]
    fn accepts_any_value_unchanged_as_any() {
        for value in [json!(null), json!("4"), json!([1, "a"]), json!({"a": {}})] {
            assert_eq!(check(&Schema::any(), value.clone()), Ok(value));
        }
    }

    #[test]
    fn refuses_a_list_of_text_where_one_value_is_expected_as_sent_more_than_once() {
        let sent_twice = json!(["1", "2"]);

        for schema in [Schema::integer(), Schema::string(), Schema::any()] {
            assert_eq!(
                check_text(&schema, sent_twice.clone()),
                failed(
                    ErrorKind::MultipleValues,
                    json!(["query"]),
                    sent_twice.clone()
                )
            );
        }
        assert_eq!(
            check_text(&Schema::array(Schema::integer()), sent_twice.clone()),
            Ok(json!([1, 2]))
        );
        assert_eq!(
            check_text(&Schema::set(Schema::string()), sent_twice.clone()),
            Ok(sent_twice.clone())
        );
        assert_eq!(
            check(&Schema::integer(), sent_twice.clone()),
            failed(ErrorKind::IntType, json!(["body"]), sent_twice)
        );
    }

    #[test]
    fn accepts_only_strings_as_strings() {
        assert_eq!(check(&Schema::string(), json!(" hot ")), Ok(json!(" hot ")));
        assert_eq!(
            check(&Schema::string(), json!(5)),
            failed(ErrorKind::StringType, json!(["body"]), json!(5))
        );
    }

    #[test]
    fn takes_only_json_integers_as_integers() {
        let integer = Schema::integer();
        for input in [json!(-5), json!(0), json!(i64::MAX), json!(i64::MIN)] {
            assert_eq!(check(&integer, input.clone()), Ok(input));
        }
        let cases = [
            (json!(4.0), ErrorKind::IntType),
            (json!(4.5), ErrorKind::IntType),
            (json!(1e300), ErrorKind::IntParsingSize),
            (json!(-1e19), ErrorKind::IntParsingSize),
            (json!(2e18), ErrorKind::IntType),
            (json!(-2e18), ErrorKind::IntType),
            (json!(-(2_f64.powi(63)) + 1024.0), ErrorKind::IntType),
            (json!(-(2_f64.powi(63))), ErrorKind::IntParsingSize),
            (json!(2_f64.powi(64) - 2048.0), ErrorKind::IntType),
            (json!(2_f64.powi(64)), ErrorKind::IntParsingSize),
            (json!("42"), ErrorKind::IntType),
            (json!(true), ErrorKind::IntType),
            (json!(null), ErrorKind::IntType),
            (json!(u64::MAX), ErrorKind::IntParsingSize),
        ];

        for (input, kind) in cases {
            assert_eq!(
                check(&integer, input.clone()),
                failed(kind, json!(["body"]), input.clone()),
                "{input}"
            );
        }
    }

    #[test]
    fn reads_integer_literals_serde_json_holds_as_floats_as_json_sends_them() {
        let integer = Schema::integer();
        let cases = [
            ("-0", ErrorKind::IntType),
            ("-9223372036854775809", ErrorKind::IntParsingSize),
            ("18446744073709551616", ErrorKind::IntParsingSize),
            ("99999999999999999999", ErrorKind::IntParsingSize),
        ];

        for (literal, kind) in cases {
            let input: Value = serde_json::from_str(literal).unwrap();
            assert_eq!(
                check(&integer, input.clone()),
                failed(kind, json!(["body"]), input),
                "{literal}"
            );
        }
    }

    #[test]
    fn reads_integers_from_text_written_as_json_writes_them() {
        let integer = Schema::integer();
        let cases = [
            (json!("-5"), json!(-5)),
            (json!("0"), json!(0)),
            (json!(i64::MIN.to_string()), json!(i64::MIN)),
            (json!(i64::MAX.to_string()), json!(i64::MAX)),
        ];
        for (input, expected) in cases {
            assert_eq!(check_text(&integer, input.clone()), Ok(expected), "{input}");
        }
        let cases = [
            (json!("4.0"), ErrorKind::IntParsing),
            (json!("4.5"), ErrorKind::IntParsing),
            (json!("4e2"), ErrorKind::IntParsing),
            (json!("+4"), ErrorKind::IntParsing),
            (json!("04"), ErrorKind::IntParsing),
            (json!("-"), ErrorKind::IntParsing),
            (json!("-0"), ErrorKind::IntParsing),
            (json!("--4"), ErrorKind::IntParsing),
            (json!("٣"), ErrorKind::IntParsing),
            (json!(" 4"), ErrorKind::IntParsing),
            (json!("4 "), ErrorKind::IntParsing),
            (json!("1_000"), ErrorKind::IntParsing),
            (json!(""), ErrorKind::IntParsing),
            (json!("99999999999999999999"), ErrorKind::IntParsingSize),
            (json!(u64::MAX.to_string()), ErrorKind::IntParsingSize),
            (json!(true), ErrorKind::IntType),
        ];

        for (input, kind) in cases {
            assert_eq!(
                check_text(&integer, input.clone()),
                failed(kind, json!(["query"]), input.clone()),
                "{input}"
            );
        }
    }

    #[test]
    fn takes_json_numbers_as_floats() {
        let number = Schema::number();

        assert_eq!(check(&number, json!(2)), Ok(json!(2.0)));
        assert_eq!(check(&number, json!(2.5)), Ok(json!(2.5)));
        for input in [json!("2.5"), json!(true), json!([])] {
            assert_eq!(
                check(&number, input.clone()),
                failed(ErrorKind::FloatType, json!(["body"]), input.clone()),
                "{input}"
            );
        }
    }

    #[test]
    fn reads_floats_from_text_written_as_json_writes_them() {
        let number = Schema::number();
        let cases = [
            ("2", 2.0),
            ("-0", -0.0),
            ("0.0", 0.0),
            ("-2.5", -2.5),
            ("0.5", 0.5),
            ("2.5e1", 25.0),
            ("2.5E-1", 0.25),
            ("1e+2", 100.0),
        ];
        for (input, expected) in cases {
            assert_eq!(
                check_text(&number, json!(input)),
                Ok(json!(expected)),
                "{input}"
            );
        }
        for input in [
            "2,5", ".5", "5.", "+5", "05", "1e", "1e+", "1.5e", "1E-", "-", "--1", "1.2.3", "٣",
            " 2.5", "2.5 ", "inf", "NaN", "0x10", "",
        ] {
            assert_eq!(
                check_text(&number, json!(input)),
                failed(ErrorKind::FloatParsing, json!(["query"]), json!(input)),
                "{input}"
            );
        }
        assert_eq!(
            check_text(&number, json!("1e999")),
            failed(ErrorKind::FiniteNumber, json!(["query"]), json!("1e999"))
        );
    }

    #[test]
    fn takes_only_true_and_false_as_booleans_in_json() {
        let boolean = Schema::boolean();

        assert_eq!(check(&boolean, json!(true)), Ok(json!(true)));
        assert_eq!(check(&boolean, json!(false)), Ok(json!(false)));
        for input in [json!(1), json!(0), json!("true"), json!({})] {
            assert_eq!(
                check(&boolean, input.clone()),
                failed(ErrorKind::BoolType, json!(["body"]), input.clone()),
                "{input}"
            );
        }
    }

    #[test]
    fn reads_booleans_from_text_as_true_false_one_or_zero() {
        let boolean = Schema::boolean();
        for (word, expected) in [("true", true), ("1", true), ("false", false), ("0", false)] {
            assert_eq!(
                check_text(&boolean, json!(word)),
                Ok(json!(expected)),
                "{word}"
            );
        }
        for word in [
            "True", "TRUE", "on", "yes", "y", "t", "off", "no", "2", " true", "",
        ] {
            assert_eq!(
                check_text(&boolean, json!(word)),
                failed(ErrorKind::BoolParsing, json!(["query"]), json!(word)),
                "{word}"
            );
        }
    }

    #[test]
    fn validates_every_array_element_and_reports_each_index() {
        let numbers = Schema::array(Schema::integer());

        assert_eq!(check(&numbers, json!([1, 2])), Ok(json!([1, 2])));
        assert_eq!(check_text(&numbers, json!(["1", "2"])), Ok(json!([1, 2])));
        assert_eq!(
            check(&numbers, json!(["a", 2, "3"])),
            Err(vec![
                ValidationError::at(ErrorKind::IntType, json!(["body", 0]), json!("a")),
                ValidationError::at(ErrorKind::IntType, json!(["body", 2]), json!("3")),
            ])
        );
        assert_eq!(
            check(&numbers, json!("1")),
            failed(ErrorKind::ListType, json!(["body"]), json!("1"))
        );
    }

    #[test]
    fn validates_object_fields_in_schema_order_and_drops_unknown_ones() {
        let item = Schema::object([
            Field::new("name", Schema::string()),
            Field::new("price", Schema::number()),
        ]);

        let validated = check(&item, json!({"price": 3, "extra": true, "name": "anvil"}));

        assert_eq!(
            validated.map(|value| value.to_string()),
            Ok(r#"{"name":"anvil","price":3.0}"#.to_owned())
        );
    }

    #[test]
    fn refuses_unknown_fields_after_the_fields_errors_in_the_order_sent() {
        let item = Schema::model(
            "Item",
            [
                Field::new("name", Schema::string()),
                Field::new("price", Schema::number()),
            ],
        )
        .unknown_fields(UnknownFields::Forbid);

        assert_eq!(
            check(
                &item,
                json!({"zeta": 1, "name": "a", "price": "x", "alpha": [2]})
            ),
            Err(vec![
                ValidationError::at(ErrorKind::FloatType, json!(["body", "price"]), json!("x")),
                ValidationError::at(ErrorKind::ExtraForbidden, json!(["body", "zeta"]), json!(1)),
                ValidationError::at(
                    ErrorKind::ExtraForbidden,
                    json!(["body", "alpha"]),
                    json!([2])
                ),
            ])
        );
        assert_eq!(
            check(&item, json!({"extra": 1})),
            Err(vec![
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body", "name"]),
                    json!({"extra": 1})
                ),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body", "price"]),
                    json!({"extra": 1})
                ),
                ValidationError::at(
                    ErrorKind::ExtraForbidden,
                    json!(["body", "extra"]),
                    json!(1)
                ),
            ])
        );
        assert_eq!(
            check(&item, json!({"price": 1, "name": "a"})),
            Ok(json!({"name": "a", "price": 1.0}))
        );
        assert_eq!(
            check(&item, json!({"name": "a", "price": 1})),
            Ok(json!({"name": "a", "price": 1.0}))
        );
    }

    #[test]
    fn ignoring_unknown_fields_leaves_the_schema_as_it_was() {
        let plain = Schema::object([Field::new("name", Schema::string())]);
        let limited = Schema::string().max_length(3);

        assert_eq!(plain.clone().unknown_fields(UnknownFields::Ignore), plain);
        assert_eq!(
            plain
                .clone()
                .unknown_fields(UnknownFields::Forbid)
                .unknown_fields(UnknownFields::Ignore),
            plain
        );
        assert_eq!(
            limited.clone().unknown_fields(UnknownFields::Ignore),
            limited
        );
        assert_eq!(
            limited
                .clone()
                .unknown_fields(UnknownFields::DecoderForbids)
                .unknown_fields(UnknownFields::Ignore),
            limited
        );
    }

    #[test]
    fn refuses_unknown_fields_the_decoder_refuses_too_without_needing_validation() {
        let login = Schema::object([Field::new("name", Schema::string())])
            .unknown_fields(UnknownFields::DecoderForbids);
        let limited = Schema::object([Field::new("name", Schema::string().max_length(3))])
            .unknown_fields(UnknownFields::DecoderForbids);

        let refused = login.validate(
            json!({"name": "ada", "admin": true}),
            Source::Json,
            &Location::root("body"),
        );

        assert!(!login.needs_validation());
        assert!(limited.needs_validation());
        assert_eq!(
            refused,
            Err(vec![ValidationError::at(
                ErrorKind::ExtraForbidden,
                json!(["body", "admin"]),
                json!(true)
            )])
        );
    }

    #[test]
    fn refuses_unknown_fields_in_a_model_met_again_inside_itself() {
        let tree = Schema::model(
            "Tree",
            [
                Field::new("name", Schema::string()),
                Field::new("child", Schema::reference("Tree")).optional(),
            ],
        )
        .unknown_fields(UnknownFields::Forbid);
        let lenient = Schema::object([Field::new("item", tree.clone())]);

        assert_eq!(
            check(
                &tree,
                json!({"name": "a", "child": {"name": "b", "child": null, "extra": true}})
            ),
            failed(
                ErrorKind::ExtraForbidden,
                json!(["body", "child", "extra"]),
                json!(true)
            )
        );
        assert_eq!(
            check(
                &lenient,
                json!({"item": {"name": "a", "child": null}, "other": 1})
            ),
            Ok(json!({"item": {"name": "a", "child": null}}))
        );
    }

    #[test]
    fn validates_the_declared_fields_in_their_order_where_they_are() {
        let item = Schema::object([
            Field::new("name", Schema::string()),
            Field::new("quantity", Schema::integer()),
            Field::new("tax", Schema::number()).optional(),
        ]);

        assert_eq!(
            check(&item, json!({"name": "anvil", "quantity": 3, "tax": null}))
                .map(|value| value.to_string()),
            Ok(r#"{"name":"anvil","quantity":3,"tax":null}"#.to_owned())
        );
        assert_eq!(
            check(&item, json!({"name": 1, "quantity": "x", "tax": 0.5})),
            Err(vec![
                ValidationError::at(ErrorKind::StringType, json!(["body", "name"]), json!(1)),
                ValidationError::at(ErrorKind::IntType, json!(["body", "quantity"]), json!("x")),
            ])
        );
    }

    #[test]
    fn reports_a_missing_field_with_the_whole_object_as_input() {
        let item = Schema::object([
            Field::new("name", Schema::string()),
            Field::new("price", Schema::number()),
        ]);

        assert_eq!(
            check(&item, json!({"price": "free"})),
            Err(vec![
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body", "name"]),
                    json!({"price": "free"})
                ),
                ValidationError::at(
                    ErrorKind::FloatType,
                    json!(["body", "price"]),
                    json!("free")
                ),
            ])
        );
        assert_eq!(
            check(&item, json!([])),
            failed(ErrorKind::ModelAttributesType, json!(["body"]), json!([]))
        );
    }

    #[test]
    fn fills_in_optional_and_default_fields() {
        let item = Schema::object([
            Field::new("description", Schema::string()).optional(),
            Field::new("tax", Schema::number()).optional(),
            Field::new("count", Schema::integer()).with_default(1),
        ]);

        assert_eq!(
            check(&item, json!({"tax": null})),
            Ok(json!({"description": null, "tax": null, "count": 1}))
        );
        assert_eq!(
            check(&item, json!({"count": null})),
            failed(ErrorKind::IntType, json!(["body", "count"]), json!(null))
        );
    }

    #[test]
    fn locates_errors_in_nested_values() {
        let order = Schema::object([Field::new(
            "items",
            Schema::array(Schema::object([Field::new("id", Schema::integer())])),
        )]);

        assert_eq!(
            check(&order, json!({"items": [{"id": 1}, {"id": "x"}]})),
            failed(
                ErrorKind::IntType,
                json!(["body", "items", 1, "id"]),
                json!("x")
            )
        );
    }

    #[test]
    fn validates_a_model_inside_itself_at_any_depth() {
        let node = Schema::model(
            "Node",
            [
                Field::new("id", Schema::integer()),
                Field::new("children", Schema::array(Schema::reference("Node")))
                    .with_default(json!([])),
            ],
        );

        assert_eq!(
            check(
                &node,
                json!({"id": 1, "children": [{"id": 2, "children": [{"id": 3}]}]})
            ),
            Ok(json!({"id": 1, "children": [{"id": 2, "children": [{"id": 3, "children": []}]}]}))
        );
        assert_eq!(
            check(
                &node,
                json!({"id": 1, "children": [{"id": 2, "children": [{"id": "x"}]}]})
            ),
            failed(
                ErrorKind::IntType,
                json!(["body", "children", 0, "children", 0, "id"]),
                json!("x")
            )
        );
    }

    // a model of the same name further in stands for the reference, as the nearest definition
    #[test]
    fn a_reference_stands_for_the_nearest_model_of_its_name() {
        let inner = Schema::model(
            "Node",
            [Field::new("next", Schema::reference("Node")).optional()],
        );
        let outer = Schema::model(
            "Node",
            [
                Field::new("inner", inner),
                Field::new("id", Schema::integer()),
            ],
        );

        assert_eq!(
            check(&outer, json!({"inner": {"next": {"next": null}}, "id": 1})),
            Ok(json!({"inner": {"next": {"next": null}}, "id": 1}))
        );
    }

    #[test]
    fn a_reference_without_its_model_passes_the_value_through() {
        assert_eq!(
            check(&Schema::reference("Node"), json!("x")),
            Ok(json!("x"))
        );
    }

    fn failed_with(kind: ErrorKind, input: Value, context: Value) -> Validated {
        Err(vec![
            ValidationError::at(kind, json!(["body"]), input).with_context(context),
        ])
    }

    fn text_failed_with(kind: ErrorKind, input: Value, context: Value) -> Validated {
        Err(vec![
            ValidationError::at(kind, json!(["query"]), input).with_context(context),
        ])
    }

    #[test]
    fn keeps_an_integer_within_its_range() {
        let byte = Schema::integer_between(0, 255);
        let large = Schema::integer_between(0, u64::MAX.into());

        assert_eq!(check(&byte, json!(255)), Ok(json!(255)));
        assert_eq!(check_text(&byte, json!("255")), Ok(json!(255)));
        assert_eq!(check(&byte, json!(0)), Ok(json!(0)));
        assert_eq!(
            check(&byte, json!(256)),
            failed_with(ErrorKind::LessThanEqual, json!(256), json!({"le": 255}))
        );
        assert_eq!(
            check(&byte, json!(-1)),
            failed_with(ErrorKind::GreaterThanEqual, json!(-1), json!({"ge": 0}))
        );
        assert_eq!(check(&large, json!(u64::MAX)), Ok(json!(u64::MAX)));
        assert_eq!(
            check_text(&large, json!(u64::MAX.to_string())),
            Ok(json!(u64::MAX))
        );
        assert_eq!(
            check_text(&large, json!("18446744073709551616")),
            text_failed_with(
                ErrorKind::LessThanEqual,
                json!("18446744073709551616"),
                json!({"le": u64::MAX})
            )
        );
    }

    #[test]
    fn a_range_wider_than_json_numbers_is_clamped_to_them() {
        let wide = Schema::integer_between(i128::MIN, i128::MAX);

        assert_eq!(
            wide,
            Schema::integer_between(i64::MIN.into(), u64::MAX.into())
        );
        assert_eq!(
            check_text(&wide, json!("-9223372036854775809")),
            text_failed_with(
                ErrorKind::GreaterThanEqual,
                json!("-9223372036854775809"),
                json!({"ge": i64::MIN})
            )
        );
        assert_eq!(
            check_text(&wide, json!("1".repeat(40))),
            failed(
                ErrorKind::IntParsingSize,
                json!(["query"]),
                json!("1".repeat(40))
            )
        );
    }

    #[test]
    fn accepts_only_the_values_of_an_enumeration() {
        let color = Schema::enumeration("Color", ["red", "green", "blue"]);
        let single = Schema::enumeration("Only", ["one"]);
        let none = Schema::enumeration("Never", Vec::<String>::new());

        assert_eq!(check(&color, json!("green")), Ok(json!("green")));
        for input in [json!("Green"), json!(1)] {
            assert_eq!(
                check(&color, input.clone()),
                failed_with(
                    ErrorKind::Enum,
                    input,
                    json!({"expected": "'red', 'green' or 'blue'"})
                )
            );
        }
        assert_eq!(
            check(&single, json!("two")),
            failed_with(ErrorKind::Enum, json!("two"), json!({"expected": "'one'"}))
        );
        assert_eq!(
            check(&none, json!("x")),
            failed_with(ErrorKind::Enum, json!("x"), json!({"expected": ""}))
        );
    }

    #[test]
    fn writes_dates_and_times_out_in_full() {
        let cases = [
            (Schema::date(), json!("2032-04-23"), json!("2032-04-23")),
            (
                Schema::time(),
                json!("10:20:00.5"),
                json!("10:20:00.500000"),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23t10:20:30.5+02:00"),
                json!("2032-04-23T10:20:30.500000+02:00"),
            ),
            (
                Schema::naive_date_time(),
                json!("2032-04-23T10:20:30"),
                json!("2032-04-23T10:20:30"),
            ),
        ];

        for (schema, input, expected) in cases {
            assert_eq!(
                check(&schema, input.clone()),
                Ok(expected.clone()),
                "{input}"
            );
            assert_eq!(check_text(&schema, input.clone()), Ok(expected), "{input}");
        }
    }

    #[test]
    fn refuses_dates_and_times_with_pydantic_errors() {
        let reason = |text: &str| json!({ "error": text });
        let cases = [
            (Schema::date(), json!(5), ErrorKind::DateType, None),
            (
                Schema::date(),
                json!("2032-02-30"),
                ErrorKind::DateParsing,
                Some(reason("day value is outside expected range")),
            ),
            (Schema::time(), json!(true), ErrorKind::TimeType, None),
            (
                Schema::time(),
                json!("25:00:00"),
                ErrorKind::TimeParsing,
                Some(reason("hour value is outside expected range of 0-23")),
            ),
            (
                Schema::time(),
                json!("10:20"),
                ErrorKind::TimeParsing,
                Some(reason("input is too short")),
            ),
            (
                Schema::time(),
                json!("10:00:00Z"),
                ErrorKind::TimezoneNaive,
                None,
            ),
            (
                Schema::date_time(),
                json!([]),
                ErrorKind::DatetimeType,
                None,
            ),
            (
                Schema::date_time(),
                json!(1_700_000_000),
                ErrorKind::DatetimeType,
                None,
            ),
            (
                Schema::date_time(),
                json!("1700000000"),
                ErrorKind::DatetimeParsing,
                Some(reason("invalid date separator, expected `-`")),
            ),
            (
                Schema::date_time(),
                json!("tomorrow"),
                ErrorKind::DatetimeParsing,
                Some(reason("invalid character in year")),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23"),
                ErrorKind::DatetimeParsing,
                Some(reason("invalid datetime separator, expected `T`")),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23 10:20:30Z"),
                ErrorKind::DatetimeParsing,
                Some(reason("invalid datetime separator, expected `T`")),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23T10:20:30-00:00"),
                ErrorKind::DatetimeParsing,
                Some(reason("the offset `-00:00` stands for an unknown offset")),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23T10:20:00"),
                ErrorKind::TimezoneAware,
                None,
            ),
            (
                Schema::naive_date_time(),
                json!("2032-04-23T10:20:00Z"),
                ErrorKind::TimezoneNaive,
                None,
            ),
        ];

        for (schema, input, kind, context) in cases {
            let error = ValidationError::at(kind, json!(["body"]), input.clone());
            let error = match context {
                Some(context) => error.with_context(context),
                None => error,
            };
            assert_eq!(check(&schema, input.clone()), Err(vec![error]), "{input}");
        }
    }

    #[test]
    fn writes_a_uuid_hyphenated_in_lowercase() {
        assert_eq!(
            check(&Schema::uuid(), json!("A8098C1AF86E11DABD1A00112444BE1E")),
            Ok(json!("a8098c1a-f86e-11da-bd1a-00112444be1e"))
        );
        assert_eq!(
            check(&Schema::uuid(), json!(1)),
            failed(ErrorKind::UuidType, json!(["body"]), json!(1))
        );
        assert_eq!(
            check(&Schema::uuid(), json!("a8098c1a")),
            failed_with(
                ErrorKind::UuidParsing,
                json!("a8098c1a"),
                json!({"error": "invalid length: expected length 32 for simple format, found 8"})
            )
        );
    }

    #[test]
    fn validates_every_value_of_a_map_under_its_key() {
        let scores = Schema::map(Schema::integer());

        assert_eq!(
            check(&scores, json!({"ada": 3, "alan": 4})),
            Ok(json!({"ada": 3, "alan": 4}))
        );
        assert_eq!(
            check(&scores, json!({"ada": "x", "alan": []})),
            Err(vec![
                ValidationError::at(ErrorKind::IntType, json!(["body", "ada"]), json!("x")),
                ValidationError::at(ErrorKind::IntType, json!(["body", "alan"]), json!([])),
            ])
        );
        assert_eq!(
            check(&scores, json!([1])),
            failed(ErrorKind::DictType, json!(["body"]), json!([1]))
        );
    }

    #[test]
    fn validates_a_set_as_a_list_of_its_items() {
        let tags = Schema::set(Schema::integer());

        assert_eq!(check(&tags, json!([1, 1, 2])), Ok(json!([1, 1, 2])));
        assert_eq!(
            check(&tags, json!({})),
            failed(ErrorKind::SetType, json!(["body"]), json!({}))
        );
        assert_eq!(
            check(&tags, json!([1, "x"])),
            failed(ErrorKind::IntType, json!(["body", 1]), json!("x"))
        );
    }

    fn member() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<i64>().prop_map(|integer| Value::from(integer.to_string())),
            "[a-z0-9.]{0,4}".prop_map(Value::from),
        ]
    }

    // near misses of JSON's number grammar as often as random text
    fn number_like() -> impl Strategy<Value = String> {
        prop_oneof![
            "[-+0-9.eE]{0,12}",
            "[-+]?0?[0-9]{0,3}([.][0-9]{0,3})?([eE][-+]?[0-9]{0,3})?",
        ]
    }

    proptest! {
        #[test]
        fn text_is_a_number_exactly_when_serde_json_reads_it_as_one(text in number_like()) {
            // past f64's range serde_json refuses what the grammar allows, and validation then answers finite_number
            prop_assume!(text.parse::<f64>().map_or(true, f64::is_finite));
            let serde = serde_json::from_str::<Number>(&text).is_ok();

            prop_assert_eq!(number_from_text(&text).is_ok(), serde);
        }

        #[test]
        fn text_is_an_integer_exactly_when_serde_json_reads_it_as_one(text in number_like()) {
            let serde = serde_json::from_str::<Value>(&text)
                .is_ok_and(|value| value.is_i64() || value.is_u64());

            prop_assert_eq!(integer_from_text(&text).is_ok(), serde);
        }

        #[test]
        fn any_i64_written_as_text_becomes_that_integer(integer in any::<i64>()) {
            prop_assert_eq!(check_text(&Schema::integer(), json!(integer.to_string())), Ok(json!(integer)));
        }

        #[test]
        fn any_finite_float_written_as_text_becomes_that_number(float in any::<f64>().prop_filter("finite", |float| float.is_finite())) {
            prop_assert_eq!(check_text(&Schema::number(), json!(float.to_string())), Ok(json!(float)));
        }

        // the declared order is validated in place and any other order through a new map
        #[test]
        fn the_order_fields_arrive_in_does_not_change_the_outcome(
            first in member(),
            second in member(),
            third in member(),
        ) {
            let schema = Schema::object([
                Field::new("a", Schema::integer()),
                Field::new("b", Schema::boolean()).optional(),
                Field::new("c", Schema::array(Schema::number())),
            ]);
            let declared = json!({"a": first, "b": second, "c": [third]});
            let reversed = json!({"c": [third], "b": second, "a": first});

            let in_place = check(&schema, declared).map(|value| value.to_string());
            let rebuilt = check(&schema, reversed).map(|value| value.to_string());
            prop_assert_eq!(in_place, rebuilt);
        }

        #[test]
        fn validating_any_string_returns_without_panicking(text in ".*") {
            for schema in [Schema::integer(), Schema::number(), Schema::boolean()] {
                let _ = check(&schema, json!(text));
            }
        }
    }
}
