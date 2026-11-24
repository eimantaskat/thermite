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

// pydantic's lax mode: strings from a URL or JSON become numbers and booleans where they parse
impl Schema {
    pub(crate) fn validate(&self, value: Value, location: &Location<'_>) -> Validated {
        self.validate_within(value, location, &Models::default())
    }

    pub(super) fn validate_within(
        &self,
        value: Value,
        location: &Location<'_>,
        models: &Models<'_>,
    ) -> Validated {
        let constraints = self.constraints.as_deref();
        let coerced = match &self.kind {
            Kind::String(_) => string(&value, constraints),
            Kind::Integer(range) => integer(&value, *range, constraints),
            Kind::Number => number(&value, constraints),
            Kind::Boolean => boolean(&value).map_err(Refusal::from),
            Kind::Array(items) => return list(items, value, location, models, constraints),
            Kind::Set(items) => return set(items, value, location, models, constraints),
            Kind::Map(values) => return map(values, value, location, models, constraints),
            Kind::Object { name, fields } => {
                let models = models.within(name.as_deref(), self);
                return object(fields, self.on_unknown_fields(), value, location, &models);
            }
            // registering the route rejects a reference without a model, so the value passes through unchecked
            Kind::Reference(name) => match models.find(name) {
                Some(model) => return model.validate_within(value, location, models),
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

impl Field {
    // `container` is what a missing-field error reports as its input, as pydantic reports the whole object
    pub(crate) fn validate(
        &self,
        value: Option<Value>,
        location: &Location<'_>,
        container: Option<&Value>,
    ) -> Validated {
        self.validate_within(value, location, container, &Models::default())
    }

    fn validate_within(
        &self,
        value: Option<Value>,
        location: &Location<'_>,
        container: Option<&Value>,
        models: &Models<'_>,
    ) -> Validated {
        match (value, &self.presence) {
            (None, Presence::Required) => Err(failure(
                ErrorKind::Missing,
                location,
                container.cloned().unwrap_or_default(),
            )),
            (None | Some(Value::Null), Presence::Optional) => Ok(Value::Null),
            (None, Presence::Default(default)) => Ok(default.clone()),
            (Some(value), _) => self.schema.validate_within(value, location, models),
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
    range: Option<IntegerRange>,
    constraints: Option<&Constraints>,
) -> Result<Coerced, Refusal> {
    let (integer, unchanged) = match value {
        Value::Number(number) => match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(integer), _, _) => (i128::from(integer), true),
            (None, Some(integer), _) => (i128::from(integer), true),
            (None, None, Some(float)) if float.fract() == 0.0 => {
                (integer_from_text(&format!("{float:.0}"))?, false)
            }
            _ => return Err(ErrorKind::IntFromFloat.into()),
        },
        Value::String(text) => (integer_from_text(text.trim())?, false),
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

fn integer_from_text(text: &str) -> Result<i128, ErrorKind> {
    // like pydantic, `4.00` is the integer 4, while `4.` and `.0` are not integers
    let text = match text.split_once('.') {
        Some((whole, zeros)) if !zeros.is_empty() && zeros.bytes().all(|byte| byte == b'0') => {
            whole
        }
        _ => text,
    };
    if let Ok(integer) = text.parse::<i128>() {
        return Ok(integer);
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        Err(ErrorKind::IntParsingSize)
    } else {
        Err(ErrorKind::IntParsing)
    }
}

fn number(value: &Value, constraints: Option<&Constraints>) -> Result<Coerced, Refusal> {
    let float = match value {
        Value::Number(number) => number.as_f64().ok_or(ErrorKind::FloatType)?,
        Value::String(text) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| ErrorKind::FloatParsing)?,
        _ => return Err(ErrorKind::FloatType.into()),
    };
    // JSON has no NaN or infinity, so serde_json refuses them
    let number = Number::from_f64(float).ok_or(ErrorKind::FiniteNumber)?;
    if let Some(constraints) = constraints {
        constraints.check_number(float)?;
    }
    Ok(Coerced::Converted(Value::Number(number)))
}

fn boolean(value: &Value) -> Result<Coerced, ErrorKind> {
    let converted = match value {
        Value::Bool(_) => return Ok(Coerced::Unchanged),
        Value::Number(number) => match number.as_i64() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(ErrorKind::BoolParsing),
        },
        Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => true,
            "0" | "off" | "f" | "false" | "n" | "no" => false,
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
    let from_timestamp = |timestamp| {
        DateTime::from_timestamp(timestamp)
            .map_err(|reason| Refusal::because(ErrorKind::DatetimeParsing, reason))
    };
    let parsed = match value {
        Value::Number(number) => number
            .as_f64()
            .ok_or(ErrorKind::DatetimeType.into())
            .and_then(from_timestamp)?,
        Value::String(text) => match DateTime::timestamp_text(text) {
            Some(timestamp) => from_timestamp(timestamp)?,
            None => DateTime::parse(text)
                .map_err(|reason| Refusal::because(ErrorKind::DatetimeFromDateParsing, reason))?,
        },
        _ => return Err(ErrorKind::DatetimeType.into()),
    };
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
    models: &Models<'_>,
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
        |index, element| items.validate_within(element, &location.index(index), models),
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
    models: &Models<'_>,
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
        |index, element| items.validate_within(element, &location.index(index), models),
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
    models: &Models<'_>,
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
        |key, member| values.validate_within(member, &location.member(key), models),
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
    models: &Models<'_>,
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
                field.validate_within(Some(member), &location.key(&field.name), None, models)
            },
            |_| {},
        )?;
        return Ok(Value::Object(members));
    }
    // like pydantic, each unknown key is reported after the fields' errors, in the order sent
    let unknown: Vec<ValidationError> = match unknown_fields {
        UnknownFields::Ignore => Vec::new(),
        UnknownFields::Forbid => members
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
                models,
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
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn check(schema: &Schema, value: Value) -> Validated {
        schema.validate(value, &Location::root("body"))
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
    fn accepts_only_strings_as_strings() {
        assert_eq!(check(&Schema::string(), json!(" hot ")), Ok(json!(" hot ")));
        assert_eq!(
            check(&Schema::string(), json!(5)),
            failed(ErrorKind::StringType, json!(["body"]), json!(5))
        );
    }

    #[test]
    fn coerces_integers_from_whole_numbers_and_numeric_strings() {
        let integer = Schema::integer();
        let cases = [
            (json!(-5), json!(-5)),
            (json!(i64::MAX), json!(i64::MAX)),
            (json!(i64::MIN.to_string()), json!(i64::MIN)),
            (json!(4.0), json!(4)),
            (json!(" +42 "), json!(42)),
            (json!("4.000"), json!(4)),
            (json!("-0.0"), json!(0)),
        ];

        for (input, expected) in cases {
            assert_eq!(check(&integer, input.clone()), Ok(expected), "{input}");
        }
    }

    #[test]
    fn rejects_integers_that_do_not_parse_or_fit() {
        let integer = Schema::integer();
        let cases = [
            (json!(4.5), ErrorKind::IntFromFloat),
            (json!(1e300), ErrorKind::IntParsingSize),
            (json!("4.5"), ErrorKind::IntParsing),
            (json!("4.01"), ErrorKind::IntParsing),
            (json!("4."), ErrorKind::IntParsing),
            (json!(".0"), ErrorKind::IntParsing),
            (json!("4.0.0"), ErrorKind::IntParsing),
            (json!(""), ErrorKind::IntParsing),
            (json!("99999999999999999999"), ErrorKind::IntParsingSize),
            (json!(u64::MAX), ErrorKind::IntParsingSize),
            (json!(u64::MAX.to_string()), ErrorKind::IntParsingSize),
            (json!(true), ErrorKind::IntType),
            (json!(null), ErrorKind::IntType),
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
    fn coerces_numbers_to_floats() {
        let number = Schema::number();

        assert_eq!(check(&number, json!(2)), Ok(json!(2.0)));
        assert_eq!(check(&number, json!(" 2.5e1")), Ok(json!(25.0)));
        assert_eq!(
            check(&number, json!("2,5")),
            failed(ErrorKind::FloatParsing, json!(["body"]), json!("2,5"))
        );
        assert_eq!(
            check(&number, json!("inf")),
            failed(ErrorKind::FiniteNumber, json!(["body"]), json!("inf"))
        );
        assert_eq!(
            check(&number, json!([])),
            failed(ErrorKind::FloatType, json!(["body"]), json!([]))
        );
    }

    #[test]
    fn coerces_booleans_from_pydantic_words_and_zero_or_one() {
        let boolean = Schema::boolean();
        for word in ["1", "on", "T", "true", "y", "Yes"] {
            assert_eq!(check(&boolean, json!(word)), Ok(json!(true)), "{word}");
        }
        for word in ["0", "OFF", "f", "False", "n", "no"] {
            assert_eq!(check(&boolean, json!(word)), Ok(json!(false)), "{word}");
        }

        assert_eq!(check(&boolean, json!(1)), Ok(json!(true)));
        assert_eq!(check(&boolean, json!(0)), Ok(json!(false)));
        assert_eq!(check(&boolean, json!(false)), Ok(json!(false)));
        assert_eq!(
            check(&boolean, json!(2)),
            failed(ErrorKind::BoolParsing, json!(["body"]), json!(2))
        );
        assert_eq!(
            check(&boolean, json!("maybe")),
            failed(ErrorKind::BoolParsing, json!(["body"]), json!("maybe"))
        );
        assert_eq!(
            check(&boolean, json!({})),
            failed(ErrorKind::BoolType, json!(["body"]), json!({}))
        );
    }

    #[test]
    fn validates_every_array_element_and_reports_each_index() {
        let numbers = Schema::array(Schema::integer());

        assert_eq!(check(&numbers, json!(["1", 2])), Ok(json!([1, 2])));
        assert_eq!(
            check(&numbers, json!(["a", 2, "b"])),
            Err(vec![
                ValidationError::at(ErrorKind::IntParsing, json!(["body", 0]), json!("a")),
                ValidationError::at(ErrorKind::IntParsing, json!(["body", 2]), json!("b")),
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
                ValidationError::at(
                    ErrorKind::FloatParsing,
                    json!(["body", "price"]),
                    json!("x")
                ),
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
        assert!(
            !plain
                .unknown_fields(UnknownFields::Ignore)
                .has_constraints()
        );
        assert_eq!(
            limited.clone().unknown_fields(UnknownFields::Ignore),
            limited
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
            check(
                &item,
                json!({"name": "anvil", "quantity": "3", "tax": null})
            )
            .map(|value| value.to_string()),
            Ok(r#"{"name":"anvil","quantity":3,"tax":null}"#.to_owned())
        );
        assert_eq!(
            check(&item, json!({"name": 1, "quantity": "x", "tax": 0.5})),
            Err(vec![
                ValidationError::at(ErrorKind::StringType, json!(["body", "name"]), json!(1)),
                ValidationError::at(
                    ErrorKind::IntParsing,
                    json!(["body", "quantity"]),
                    json!("x")
                ),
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
                    ErrorKind::FloatParsing,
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
                ErrorKind::IntParsing,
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
                json!({"id": "1", "children": [{"id": 2, "children": [{"id": "3"}]}]})
            ),
            Ok(json!({"id": 1, "children": [{"id": 2, "children": [{"id": 3, "children": []}]}]}))
        );
        assert_eq!(
            check(
                &node,
                json!({"id": 1, "children": [{"id": 2, "children": [{"id": "x"}]}]})
            ),
            failed(
                ErrorKind::IntParsing,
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

    #[test]
    fn keeps_an_integer_within_its_range() {
        let byte = Schema::integer_between(0, 255);
        let large = Schema::integer_between(0, u64::MAX.into());

        assert_eq!(check(&byte, json!("255")), Ok(json!(255)));
        assert_eq!(check(&byte, json!(0)), Ok(json!(0)));
        assert_eq!(
            check(&byte, json!(256)),
            failed_with(ErrorKind::LessThanEqual, json!(256), json!({"le": 255}))
        );
        assert_eq!(
            check(&byte, json!("-1")),
            failed_with(ErrorKind::GreaterThanEqual, json!("-1"), json!({"ge": 0}))
        );
        assert_eq!(check(&large, json!(u64::MAX)), Ok(json!(u64::MAX)));
        assert_eq!(
            check(&large, json!(u64::MAX.to_string())),
            Ok(json!(u64::MAX))
        );
        assert_eq!(
            check(&large, json!("18446744073709551616")),
            failed_with(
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
            check(&wide, json!("-9223372036854775809")),
            failed_with(
                ErrorKind::GreaterThanEqual,
                json!("-9223372036854775809"),
                json!({"ge": i64::MIN})
            )
        );
        assert_eq!(
            check(&wide, json!("1".repeat(40))),
            failed(
                ErrorKind::IntParsingSize,
                json!(["body"]),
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
            (Schema::time(), json!("10:20"), json!("10:20:00")),
            (
                Schema::date_time(),
                json!("2032-04-23 10:20:30.5+02:00"),
                json!("2032-04-23T10:20:30.500000+02:00"),
            ),
            (
                Schema::date_time(),
                json!(1_700_000_000),
                json!("2023-11-14T22:13:20Z"),
            ),
            (
                Schema::date_time(),
                json!("1700000000.25"),
                json!("2023-11-14T22:13:20.250000Z"),
            ),
            (
                Schema::naive_date_time(),
                json!("2032-04-23"),
                json!("2032-04-23T00:00:00"),
            ),
        ];

        for (schema, input, expected) in cases {
            assert_eq!(check(&schema, input.clone()), Ok(expected), "{input}");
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
                json!("25:00"),
                ErrorKind::TimeParsing,
                Some(reason("hour value is outside expected range of 0-23")),
            ),
            (
                Schema::time(),
                json!("10:00Z"),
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
                json!("tomorrow"),
                ErrorKind::DatetimeFromDateParsing,
                Some(reason("invalid character in year")),
            ),
            (
                Schema::date_time(),
                json!(1e20),
                ErrorKind::DatetimeParsing,
                Some(reason(
                    "dates after 9999 are not supported as unix timestamps",
                )),
            ),
            (
                Schema::date_time(),
                json!("2032-04-23T10:20"),
                ErrorKind::TimezoneAware,
                None,
            ),
            (
                Schema::naive_date_time(),
                json!("2032-04-23T10:20Z"),
                ErrorKind::TimezoneNaive,
                None,
            ),
            (
                Schema::naive_date_time(),
                json!(0),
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
            check(&scores, json!({"ada": "3", "alan": 4})),
            Ok(json!({"ada": 3, "alan": 4}))
        );
        assert_eq!(
            check(&scores, json!({"ada": "x", "alan": []})),
            Err(vec![
                ValidationError::at(ErrorKind::IntParsing, json!(["body", "ada"]), json!("x")),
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

        assert_eq!(check(&tags, json!(["1", 1, 2])), Ok(json!([1, 1, 2])));
        assert_eq!(
            check(&tags, json!({})),
            failed(ErrorKind::SetType, json!(["body"]), json!({}))
        );
        assert_eq!(
            check(&tags, json!([1, "x"])),
            failed(ErrorKind::IntParsing, json!(["body", 1]), json!("x"))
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

    proptest! {
        #[test]
        fn any_i64_written_as_text_becomes_that_integer(integer in any::<i64>()) {
            prop_assert_eq!(check(&Schema::integer(), json!(integer.to_string())), Ok(json!(integer)));
        }

        #[test]
        fn any_finite_float_written_as_text_becomes_that_number(float in any::<f64>().prop_filter("finite", |float| float.is_finite())) {
            prop_assert_eq!(check(&Schema::number(), json!(float.to_string())), Ok(json!(float)));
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
