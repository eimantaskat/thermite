use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::{self, Write as _};
use std::sync::{Arc, OnceLock};

use http::StatusCode;
use serde_json::{Value, json};

use crate::handler::Response;
use crate::response::{attach_error, json_response};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    Missing,
    StringType,
    IntType,
    IntParsing,
    IntParsingSize,
    FloatType,
    FloatParsing,
    FiniteNumber,
    BoolType,
    BoolParsing,
    ListType,
    SetType,
    DictType,
    ModelAttributesType,
    ExtraForbidden,
    MultipleValues,
    JsonInvalid,
    UploadFileType,
    GreaterThanEqual,
    LessThanEqual,
    GreaterThan,
    LessThan,
    MultipleOf,
    StringTooShort,
    StringTooLong,
    StringPatternMismatch,
    TooShort,
    TooLong,
    Enum,
    DateType,
    DateParsing,
    TimeType,
    TimeParsing,
    DatetimeType,
    DatetimeParsing,
    TimezoneAware,
    TimezoneNaive,
    UuidType,
    UuidParsing,
}

impl ErrorKind {
    // the same `type` and `msg` pairs that pydantic reports, a `{key}` in the message standing for that key of the context
    fn type_and_message(self) -> (&'static str, &'static str) {
        match self {
            Self::Missing => ("missing", "Field required"),
            Self::StringType => ("string_type", "Input should be a valid string"),
            Self::IntType => ("int_type", "Input should be a valid integer"),
            Self::IntParsing => (
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer",
            ),
            Self::IntParsingSize => (
                "int_parsing_size",
                "Unable to parse input string as an integer, exceeded maximum size",
            ),
            Self::FloatType => ("float_type", "Input should be a valid number"),
            Self::FloatParsing => (
                "float_parsing",
                "Input should be a valid number, unable to parse string as a number",
            ),
            Self::FiniteNumber => ("finite_number", "Input should be a finite number"),
            Self::BoolType => ("bool_type", "Input should be a valid boolean"),
            Self::BoolParsing => (
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            ),
            Self::ListType => ("list_type", "Input should be a valid list"),
            Self::SetType => ("set_type", "Input should be a valid set"),
            Self::DictType => ("dict_type", "Input should be a valid dictionary"),
            Self::ModelAttributesType => (
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
            ),
            Self::ExtraForbidden => ("extra_forbidden", "Extra inputs are not permitted"),
            // Thermite's own, for a single value sent more than once, which pydantic never sees
            Self::MultipleValues => ("multiple_values", "Input should be a single value"),
            Self::JsonInvalid => ("json_invalid", "JSON decode error"),
            Self::UploadFileType => (
                "value_error",
                "Value error, Expected UploadFile, received: <class 'str'>",
            ),
            Self::GreaterThanEqual => (
                "greater_than_equal",
                "Input should be greater than or equal to {ge}",
            ),
            Self::LessThanEqual => (
                "less_than_equal",
                "Input should be less than or equal to {le}",
            ),
            Self::GreaterThan => ("greater_than", "Input should be greater than {gt}"),
            Self::LessThan => ("less_than", "Input should be less than {lt}"),
            Self::MultipleOf => ("multiple_of", "Input should be a multiple of {multiple_of}"),
            Self::StringTooShort => (
                "string_too_short",
                "String should have at least {min_length} character{expected_plural}",
            ),
            Self::StringTooLong => (
                "string_too_long",
                "String should have at most {max_length} character{expected_plural}",
            ),
            Self::StringPatternMismatch => (
                "string_pattern_mismatch",
                "String should match pattern '{pattern}'",
            ),
            Self::TooShort => (
                "too_short",
                "{field_type} should have at least {min_length} item{expected_plural} after validation, not {actual_length}",
            ),
            Self::TooLong => (
                "too_long",
                "{field_type} should have at most {max_length} item{expected_plural} after validation, not {actual_length}",
            ),
            Self::Enum => ("enum", "Input should be {expected}"),
            Self::DateType => ("date_type", "Input should be a valid date"),
            Self::DateParsing => (
                "date_parsing",
                "Input should be a valid date in the format YYYY-MM-DD, {error}",
            ),
            Self::TimeType => ("time_type", "Input should be a valid time"),
            Self::TimeParsing => (
                "time_parsing",
                "Input should be in a valid time format, {error}",
            ),
            Self::DatetimeType => ("datetime_type", "Input should be a valid datetime"),
            Self::DatetimeParsing => (
                "datetime_parsing",
                "Input should be a valid datetime, {error}",
            ),
            Self::TimezoneAware => ("timezone_aware", "Input should have timezone info"),
            Self::TimezoneNaive => ("timezone_naive", "Input should not have timezone info"),
            Self::UuidType => (
                "uuid_type",
                "UUID input should be a string, bytes or UUID object",
            ),
            Self::UuidParsing => ("uuid_parsing", "Input should be a valid UUID, {error}"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum LocationItem<'text> {
    Source(&'static str),
    Key(&'text Arc<str>),
    // a key of a map, copied into an error only when one is reported
    Member(&'text str),
    Index(usize),
}

// what an error keeps of its location: sources and names shared, never copied into strings
#[derive(Debug, Clone)]
enum Segment {
    Source(&'static str),
    Key(Arc<str>),
    Index(usize),
}

impl Segment {
    fn key(&self) -> Option<&str> {
        match self {
            Self::Source(source) => Some(source),
            Self::Key(key) => Some(key),
            Self::Index(_) => None,
        }
    }

    fn index(&self) -> Option<usize> {
        match self {
            Self::Index(index) => Some(*index),
            Self::Source(_) | Self::Key(_) => None,
        }
    }

    fn to_json(&self) -> Value {
        match self.key() {
            Some(key) => Value::from(key),
            None => Value::from(self.index()),
        }
    }
}

// a source and a key of the same text are the same `loc` entry
impl PartialEq for Segment {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key() && self.index() == other.index()
    }
}

impl Eq for Segment {}

impl fmt::Display for Segment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(source) => write_json_string(formatter, source),
            Self::Key(key) => write_json_string(formatter, key),
            Self::Index(index) => write!(formatter, "{index}"),
        }
    }
}

// escapes the way serde_json does, without the `Value` it needs to write a string
fn write_json_string(formatter: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    formatter.write_char('"')?;
    for character in text.chars() {
        match character {
            '"' => formatter.write_str("\\\"")?,
            '\\' => formatter.write_str("\\\\")?,
            '\u{8}' => formatter.write_str("\\b")?,
            '\u{c}' => formatter.write_str("\\f")?,
            '\n' => formatter.write_str("\\n")?,
            '\r' => formatter.write_str("\\r")?,
            '\t' => formatter.write_str("\\t")?,
            control if control < ' ' => write!(formatter, "\\u{:04x}", u32::from(control))?,
            character => formatter.write_char(character)?,
        }
    }
    formatter.write_char('"')
}

// the bytes `write_json_string` writes for the character
pub(crate) fn escaped_length(character: char) -> usize {
    match character {
        '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
        control if control < ' ' => 6,
        character => character.len_utf8(),
    }
}

// the errors one validation has found, so that it stops at the request's error limit
#[derive(Debug)]
pub(crate) struct ErrorReport {
    error_limit: usize,
    input_size_limit: usize,
    found: Cell<usize>,
}

impl ErrorReport {
    pub(crate) fn new(error_limit: usize, input_size_limit: usize) -> Self {
        Self {
            error_limit,
            input_size_limit,
            found: Cell::new(0),
        }
    }

    #[cfg(test)]
    pub(crate) fn unlimited() -> Self {
        Self::new(usize::MAX, usize::MAX)
    }

    // never before an error is found, so a validation that stops early has always failed
    pub(crate) fn is_full(&self) -> bool {
        self.found.get() >= self.error_limit.max(1)
    }

    pub(crate) fn add(&self, count: usize) {
        self.found.set(self.found.get().saturating_add(count));
    }

    // for errors dropped in favour of another, which `add` counted
    pub(crate) fn remove(&self, count: usize) {
        self.found.set(self.found.get().saturating_sub(count));
    }

    pub(crate) fn input_size_limit(&self) -> usize {
        self.input_size_limit
    }
}

// each level borrows its parent, so nothing is allocated until an error needs the full path
#[derive(Debug)]
pub(crate) struct Location<'parent> {
    parent: Option<&'parent Location<'parent>>,
    item: LocationItem<'parent>,
    // the bytes of JSON the client's keys are cut to fit, carried down from the root
    size_limit: usize,
}

impl<'parent> Location<'parent> {
    pub(crate) fn root(source: &'static str) -> Self {
        Self::root_within(source, usize::MAX)
    }

    pub(crate) fn root_within(source: &'static str, size_limit: usize) -> Self {
        Self {
            parent: None,
            item: LocationItem::Source(source),
            size_limit,
        }
    }

    pub(crate) fn key<'child>(&'child self, key: &'child Arc<str>) -> Location<'child> {
        self.child(LocationItem::Key(key))
    }

    pub(crate) fn member<'child>(&'child self, key: &'child str) -> Location<'child> {
        self.child(LocationItem::Member(key))
    }

    pub(crate) fn index(&self, index: usize) -> Location<'_> {
        self.child(LocationItem::Index(index))
    }

    fn child<'child>(&'child self, item: LocationItem<'child>) -> Location<'child> {
        Location {
            parent: Some(self),
            item,
            size_limit: self.size_limit,
        }
    }

    fn ancestors(&self) -> impl Iterator<Item = &Location<'parent>> {
        std::iter::successors(Some(self), |location| location.parent)
    }

    fn to_segments(&self) -> Vec<Segment> {
        let share = self.member_share();
        let mut segments = Vec::with_capacity(self.ancestors().count());
        segments.extend(self.ancestors().map(|location| match location.item {
            LocationItem::Source(source) => Segment::Source(source),
            LocationItem::Key(key) => Segment::Key(Arc::clone(key)),
            LocationItem::Member(key) => Segment::Key(Arc::from(cut_to(key, share))),
            LocationItem::Index(index) => Segment::Index(index),
        }));
        segments.reverse();
        segments
    }

    // the most bytes of JSON each key the client sent may keep, the same for all, so the `loc` fits its limit
    fn member_share(&self) -> usize {
        let mut fixed = 2;
        let mut members = Vec::new();
        for (position, location) in self.ancestors().enumerate() {
            fixed += usize::from(position > 0);
            fixed += match location.item {
                LocationItem::Source(text) => json_string_length(text),
                LocationItem::Key(key) => json_string_length(key),
                LocationItem::Member(key) => {
                    members.push(key.chars().map(escaped_length).sum::<usize>());
                    2
                }
                LocationItem::Index(index) => decimal_length(index),
            };
        }
        let budget = self.size_limit.saturating_sub(fixed);
        let fits = |share: usize| {
            members
                .iter()
                .map(|&length| length.min(share))
                .fold(0, usize::saturating_add)
                <= budget
        };
        let longest = members.iter().copied().max().unwrap_or(0);
        if fits(longest) {
            return longest;
        }
        // the largest share that fits, between one that does and one that doesn't
        let (mut low, mut high) = (0, longest);
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if fits(middle) {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }
}

fn json_string_length(text: &str) -> usize {
    2 + text.chars().map(escaped_length).sum::<usize>()
}

fn decimal_length(number: usize) -> usize {
    std::iter::successors(Some(number), |rest| (*rest >= 10).then_some(rest / 10)).count()
}

// the longest start of `text` whose escaped characters take at most `bytes`
pub(crate) fn cut_to(text: &str, bytes: usize) -> &str {
    let mut taken = 0;
    for (position, character) in text.char_indices() {
        taken += escaped_length(character);
        if taken > bytes {
            return &text[..position];
        }
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValidationError {
    kind: ErrorKind,
    location: Vec<Segment>,
    input: Value,
    context: Option<Value>,
}

impl ValidationError {
    pub(crate) fn new(kind: ErrorKind, location: &Location<'_>, input: Value) -> Self {
        Self {
            kind,
            location: location.to_segments(),
            input,
            context: None,
        }
    }

    // takes `loc` as JSON, so tests can write it the way it appears in the response
    #[cfg(test)]
    #[allow(clippy::expect_used)] // only given literal locations
    pub(crate) fn at(kind: ErrorKind, location: Value, input: Value) -> Self {
        let segment = |item: Value| match item {
            Value::String(key) => Segment::Key(Arc::from(key)),
            index => Segment::Index(serde_json::from_value(index).expect("a key or an index")),
        };
        let items: Vec<Value> = serde_json::from_value(location).expect("a JSON array");
        Self {
            kind,
            location: items.into_iter().map(segment).collect(),
            input,
            context: None,
        }
    }

    // for an input validated in another form than it was sent in
    pub(crate) fn set_input(&mut self, input: Value) {
        self.input = input;
    }

    pub(crate) fn with_context(mut self, context: Value) -> Self {
        self.context = Some(context);
        self
    }

    fn message(&self) -> Cow<'static, str> {
        let (_, template) = self.kind.type_and_message();
        render(template, self.context.as_ref())
    }

    pub(crate) fn to_json(&self) -> Value {
        let (kind, _) = self.kind.type_and_message();
        let message = self.message();
        let location: Vec<Value> = self.location.iter().map(Segment::to_json).collect();
        let mut error = json!({
            "type": kind,
            "loc": location,
            "msg": message,
            "input": self.input,
        });
        if let Some(context) = &self.context {
            error["ctx"] = context.clone();
        }
        error
    }
}

// written straight from the errors, since building a `Value` per error first doubles the work
impl fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, _) = self.kind.type_and_message();
        write!(formatter, r#"{{"type":"{kind}","loc":["#)?;
        for (index, segment) in self.location.iter().enumerate() {
            if index > 0 {
                formatter.write_str(",")?;
            }
            write!(formatter, "{segment}")?;
        }
        formatter.write_str(r#"],"msg":"#)?;
        write_json_string(formatter, &self.message())?;
        write!(formatter, r#","input":{}"#, self.input)?;
        if let Some(context) = &self.context {
            write!(formatter, r#","ctx":{context}"#)?;
        }
        formatter.write_str("}")
    }
}

// fills each `{key}` with the context's value, text as it is and anything else as JSON, the way pydantic does
fn render(template: &'static str, context: Option<&Value>) -> Cow<'static, str> {
    let Some(context) = context
        .and_then(Value::as_object)
        .filter(|_| template.contains('{'))
    else {
        return Cow::Borrowed(template);
    };
    let mut message = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{')
        && let Some((key, after)) = after.split_once('}')
    {
        message.push_str(before);
        match (key, context.get(key)) {
            (_, Some(Value::String(text))) => message.push_str(text),
            // as pydantic-core writes a float limit, through Rust's Display: `0` for 0.0, `10.5`
            (_, Some(Value::Number(number))) if number.is_f64() => {
                let _ = write!(message, "{}", number.as_f64().unwrap_or_default());
            }
            // a set that stopped counting once past its limit
            ("actual_length", Some(Value::Null)) => message.push_str("more"),
            (_, Some(value)) => message.push_str(&value.to_string()),
            ("expected_plural", None) => {
                let length = context
                    .get("min_length")
                    .or_else(|| context.get("max_length"));
                if length.and_then(Value::as_u64) != Some(1) {
                    message.push('s');
                }
            }
            (_, None) => {
                message.push('{');
                message.push_str(key);
                message.push('}');
            }
        }
        rest = after;
    }
    message.push_str(rest);
    Cow::Owned(message)
}

// keeps going after a failure so the response lists every problem, like FastAPI
pub(crate) fn collect_all<T>(
    results: impl IntoIterator<Item = Result<T, Vec<ValidationError>>>,
) -> Result<Vec<T>, Vec<ValidationError>> {
    let mut values = Vec::new();
    let mut errors = Vec::new();
    for result in results {
        match result {
            Ok(value) => values.push(value),
            Err(mut failures) => errors.append(&mut failures),
        }
    }
    if errors.is_empty() {
        Ok(values)
    } else {
        Err(errors)
    }
}

/// FastAPI's `RequestValidationError`: why a request did not match its route, answered as a 422.
#[derive(Debug, Clone)]
pub struct RequestValidationError {
    errors: Vec<ValidationError>,
    // built only when an exception handler asks, since the 422 body is written without them
    values: OnceLock<Vec<Value>>,
}

impl RequestValidationError {
    fn new(errors: Vec<ValidationError>) -> Self {
        Self {
            errors,
            values: OnceLock::new(),
        }
    }

    /// The errors, each `{"type", "loc", "msg", "input"}` as in the 422's `detail`.
    #[must_use]
    pub fn errors(&self) -> &[Value] {
        self.values
            .get_or_init(|| self.errors.iter().map(ValidationError::to_json).collect())
    }

    /// The 422 answering the error, `{"detail": [...]}` with its errors.
    ///
    /// The response carries the error too, so an exception handler can still read it.
    #[must_use]
    pub fn into_response(self) -> Response {
        let mut response = json_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            Detail(&self.errors).to_string(),
        );
        attach_error(&mut response, Arc::new(self));
        response
    }
}

impl PartialEq for RequestValidationError {
    fn eq(&self, other: &Self) -> bool {
        self.errors == other.errors
    }
}

impl Eq for RequestValidationError {}

impl fmt::Display for RequestValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.errors.len();
        let plural = if count == 1 { "" } else { "s" };
        write!(formatter, "{count} validation error{plural} in the request")
    }
}

impl std::error::Error for RequestValidationError {}

struct Detail<'errors>(&'errors [ValidationError]);

impl fmt::Display for Detail<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(r#"{"detail":["#)?;
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str(",")?;
            }
            write!(formatter, "{error}")?;
        }
        formatter.write_str("]}")
    }
}

// lists at most `error_limit` of the errors, in the order found
pub(crate) fn validation_failed(mut errors: Vec<ValidationError>, error_limit: usize) -> Response {
    errors.truncate(error_limit);
    RequestValidationError::new(errors).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::response::response_error;

    const KINDS: [ErrorKind; 37] = [
        ErrorKind::Missing,
        ErrorKind::StringType,
        ErrorKind::IntType,
        ErrorKind::IntParsing,
        ErrorKind::IntParsingSize,
        ErrorKind::FloatType,
        ErrorKind::FloatParsing,
        ErrorKind::FiniteNumber,
        ErrorKind::BoolType,
        ErrorKind::BoolParsing,
        ErrorKind::ListType,
        ErrorKind::ModelAttributesType,
        ErrorKind::JsonInvalid,
        ErrorKind::SetType,
        ErrorKind::DictType,
        ErrorKind::UploadFileType,
        ErrorKind::GreaterThanEqual,
        ErrorKind::LessThanEqual,
        ErrorKind::GreaterThan,
        ErrorKind::LessThan,
        ErrorKind::MultipleOf,
        ErrorKind::StringTooShort,
        ErrorKind::StringTooLong,
        ErrorKind::StringPatternMismatch,
        ErrorKind::TooShort,
        ErrorKind::TooLong,
        ErrorKind::Enum,
        ErrorKind::DateType,
        ErrorKind::DateParsing,
        ErrorKind::TimeType,
        ErrorKind::TimeParsing,
        ErrorKind::DatetimeType,
        ErrorKind::DatetimeParsing,
        ErrorKind::TimezoneAware,
        ErrorKind::TimezoneNaive,
        ErrorKind::UuidType,
        ErrorKind::UuidParsing,
    ];

    #[test]
    fn a_request_validation_error_counts_its_errors() {
        let missing = ValidationError::at(ErrorKind::Missing, json!(["body"]), json!({}));
        let one = RequestValidationError::new(vec![missing.clone()]);
        let two = RequestValidationError::new(vec![missing.clone(), missing]);

        assert_eq!(one.to_string(), "1 validation error in the request");
        assert_eq!(two.to_string(), "2 validation errors in the request");
    }

    #[test]
    fn uses_the_type_and_message_pairs_of_pydantic() {
        assert_eq!(KINDS.map(ErrorKind::type_and_message), PYDANTIC_PAIRS);
    }

    const PYDANTIC_PAIRS: [(&str, &str); 37] = [
        ("missing", "Field required"),
        ("string_type", "Input should be a valid string"),
        ("int_type", "Input should be a valid integer"),
        (
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        ),
        (
            "int_parsing_size",
            "Unable to parse input string as an integer, exceeded maximum size",
        ),
        ("float_type", "Input should be a valid number"),
        (
            "float_parsing",
            "Input should be a valid number, unable to parse string as a number",
        ),
        ("finite_number", "Input should be a finite number"),
        ("bool_type", "Input should be a valid boolean"),
        (
            "bool_parsing",
            "Input should be a valid boolean, unable to interpret input",
        ),
        ("list_type", "Input should be a valid list"),
        (
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        ),
        ("json_invalid", "JSON decode error"),
        ("set_type", "Input should be a valid set"),
        ("dict_type", "Input should be a valid dictionary"),
        (
            "value_error",
            "Value error, Expected UploadFile, received: <class 'str'>",
        ),
        (
            "greater_than_equal",
            "Input should be greater than or equal to {ge}",
        ),
        (
            "less_than_equal",
            "Input should be less than or equal to {le}",
        ),
        ("greater_than", "Input should be greater than {gt}"),
        ("less_than", "Input should be less than {lt}"),
        ("multiple_of", "Input should be a multiple of {multiple_of}"),
        (
            "string_too_short",
            "String should have at least {min_length} character{expected_plural}",
        ),
        (
            "string_too_long",
            "String should have at most {max_length} character{expected_plural}",
        ),
        (
            "string_pattern_mismatch",
            "String should match pattern '{pattern}'",
        ),
        (
            "too_short",
            "{field_type} should have at least {min_length} item{expected_plural} after validation, not {actual_length}",
        ),
        (
            "too_long",
            "{field_type} should have at most {max_length} item{expected_plural} after validation, not {actual_length}",
        ),
        ("enum", "Input should be {expected}"),
        ("date_type", "Input should be a valid date"),
        (
            "date_parsing",
            "Input should be a valid date in the format YYYY-MM-DD, {error}",
        ),
        ("time_type", "Input should be a valid time"),
        (
            "time_parsing",
            "Input should be in a valid time format, {error}",
        ),
        ("datetime_type", "Input should be a valid datetime"),
        (
            "datetime_parsing",
            "Input should be a valid datetime, {error}",
        ),
        ("timezone_aware", "Input should have timezone info"),
        ("timezone_naive", "Input should not have timezone info"),
        (
            "uuid_type",
            "UUID input should be a string, bytes or UUID object",
        ),
        ("uuid_parsing", "Input should be a valid UUID, {error}"),
    ];

    #[test]
    fn fills_a_message_from_its_context() {
        let enumeration =
            ValidationError::at(ErrorKind::Enum, json!(["query", "color"]), json!("x"))
                .with_context(json!({"expected": "'red' or \"blue\""}));
        let bound = ValidationError::at(ErrorKind::LessThanEqual, json!(["body"]), json!(300))
            .with_context(json!({"le": 255}));
        let unknown = ValidationError::at(ErrorKind::DateParsing, json!(["body"]), json!(""))
            .with_context(json!({"other": 1}));

        assert_eq!(
            enumeration.to_json()["msg"],
            "Input should be 'red' or \"blue\""
        );
        assert_eq!(
            enumeration.to_string(),
            r#"{"type":"enum","loc":["query","color"],"msg":"Input should be 'red' or \"blue\"","input":"x","ctx":{"expected":"'red' or \"blue\""}}"#
        );
        assert_eq!(
            bound.to_json()["msg"],
            "Input should be less than or equal to 255"
        );
        assert_eq!(
            unknown.to_json()["msg"],
            "Input should be a valid date in the format YYYY-MM-DD, {error}"
        );
    }

    #[test]
    fn writes_float_limits_plurals_and_open_lengths_as_pydantic_does() {
        let message = |kind, context| {
            ValidationError::at(kind, json!(["body"]), json!(null))
                .with_context(context)
                .to_json()["msg"]
                .clone()
        };

        assert_eq!(
            message(ErrorKind::GreaterThan, json!({"gt": 0.0})),
            "Input should be greater than 0"
        );
        assert_eq!(
            message(ErrorKind::LessThan, json!({"lt": 1e20})),
            "Input should be less than 100000000000000000000"
        );
        assert_eq!(
            message(ErrorKind::MultipleOf, json!({"multiple_of": 0.5})),
            "Input should be a multiple of 0.5"
        );
        assert_eq!(
            message(ErrorKind::StringTooShort, json!({"min_length": 1})),
            "String should have at least 1 character"
        );
        assert_eq!(
            message(ErrorKind::StringTooLong, json!({"max_length": 4})),
            "String should have at most 4 characters"
        );
        assert_eq!(
            message(
                ErrorKind::TooShort,
                json!({"field_type": "List", "min_length": 2, "actual_length": 1})
            ),
            "List should have at least 2 items after validation, not 1"
        );
        assert_eq!(
            message(
                ErrorKind::TooLong,
                json!({"field_type": "Set", "max_length": 1, "actual_length": null})
            ),
            "Set should have at most 1 item after validation, not more"
        );
    }

    #[test]
    fn locates_a_map_member_by_its_key() {
        let body = Location::root("body");

        let error = ValidationError::new(ErrorKind::IntType, &body.member("ada"), json!(null));

        assert_eq!(
            error,
            ValidationError::at(ErrorKind::IntType, json!(["body", "ada"]), json!(null))
        );
    }

    #[test]
    fn builds_locations_from_the_root_down() {
        let body = Location::root("body");
        let tags_name = Arc::from("tags");
        let tags = body.key(&tags_name);

        let error = ValidationError::new(ErrorKind::StringType, &tags.index(1), json!(5));

        assert_eq!(
            error,
            ValidationError::at(ErrorKind::StringType, json!(["body", "tags", 1]), json!(5))
        );
    }

    fn location_within(limit: usize, first: &str, second: Option<&str>) -> Value {
        let body = Location::root_within("body", limit);
        let map_name = Arc::from("m");
        let map = body.key(&map_name);
        let outer = map.member(first);
        let error = match second {
            Some(second) => ValidationError::new(
                ErrorKind::IntType,
                &outer.member(second).index(0),
                json!(null),
            ),
            None => ValidationError::new(ErrorKind::IntType, &outer.index(0), json!(null)),
        };
        error.to_json()["loc"].take()
    }

    #[test]
    fn keeps_a_location_at_its_size_limit_whole_and_cuts_a_key_the_client_sent_one_past_it() {
        let whole = json!(["body", "m", "abcdefghij", 0]);
        let size = whole.to_string().len();

        assert_eq!(location_within(size, "abcdefghij", None), whole);
        assert_eq!(
            location_within(size - 1, "abcdefghij", None),
            json!(["body", "m", "abcdefghi", 0])
        );
    }

    #[test]
    fn cuts_the_longest_keys_to_one_share_and_keeps_the_shorter_whole() {
        let whole = json!(["body", "m", "abcdefghij", "xyz", 0]);
        let size = whole.to_string().len();

        // four bytes fewer leave the long key six characters, the short one all three
        let cut = location_within(size - 4, "abcdefghij", Some("xyz"));
        let even = location_within(size - 9, "abcdefghij", Some("xyz"));

        assert_eq!(cut, json!(["body", "m", "abcdef", "xyz", 0]));
        assert_eq!(even, json!(["body", "m", "ab", "xy", 0]));
        assert!(cut.to_string().len() <= size - 4);
    }

    #[test]
    fn cuts_a_key_at_the_last_whole_escaped_character_and_keeps_what_the_app_named() {
        let whole = json!(["body", "m", "a\u{e9}\n", 0]);
        let size = whole.to_string().len();

        assert_eq!(location_within(size, "a\u{e9}\n", None), whole);
        assert_eq!(
            location_within(size - 1, "a\u{e9}\n", None),
            json!(["body", "m", "a\u{e9}", 0])
        );
        assert_eq!(
            location_within(size - 2, "a\u{e9}\n", None),
            json!(["body", "m", "a\u{e9}", 0])
        );
        assert_eq!(
            location_within(size - 3, "a\u{e9}\n", None),
            json!(["body", "m", "a", 0])
        );
        assert_eq!(
            location_within(0, "a\u{e9}\n", None),
            json!(["body", "m", "", 0])
        );
    }

    proptest! {
        #[test]
        fn writes_keys_the_way_serde_json_does(key in any::<String>()) {
            let segment = Segment::Key(Arc::from(key.as_str()));

            prop_assert_eq!(segment.to_string(), Value::from(key).to_string());
        }
    }

    #[test]
    fn writes_the_short_escapes_the_way_serde_json_does() {
        let key = "\"\\\u{8}\u{c}\n\r\t\u{1}/\u{e9}";

        assert_eq!(
            Segment::Key(Arc::from(key)).to_string(),
            Value::from(key).to_string()
        );
    }

    #[test]
    fn renders_errors_in_fastapi_key_order() {
        let errors = vec![
            ValidationError::at(ErrorKind::StringType, json!(["body", "tags", 1]), json!(5)),
            ValidationError::at(ErrorKind::JsonInvalid, json!(["body"]), json!({}))
                .with_context(json!({ "error": "expected value" })),
        ];

        let response = validation_failed(errors, usize::MAX);

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(
            response.body().as_bytes().unwrap(),
            concat!(
                r#"{"detail":["#,
                r#"{"type":"string_type","loc":["body","tags",1],"msg":"Input should be a valid string","input":5},"#,
                r#"{"type":"json_invalid","loc":["body"],"msg":"JSON decode error","input":{},"ctx":{"error":"expected value"}}"#,
                r"]}"
            )
        );
    }

    #[test]
    fn types_and_messages_need_no_escaping_in_json() {
        for (kind, message) in KINDS.map(ErrorKind::type_and_message) {
            assert_eq!(Value::from(kind).to_string(), format!("\"{kind}\""));
            assert_eq!(Value::from(message).to_string(), format!("\"{message}\""));
        }
    }

    #[test]
    fn the_body_holds_the_errors_an_exception_handler_sees() {
        let errors = KINDS
            .into_iter()
            .enumerate()
            .map(|(index, kind)| {
                let error = ValidationError::at(
                    kind,
                    json!(["body", "a \"quoted\" key", index]),
                    json!({ "text": "line\nbreak \u{e9}", "list": [1.5, null, true] }),
                );
                if index % 2 == 0 {
                    error.with_context(json!({ "error": "back\\slash" }))
                } else {
                    error
                }
            })
            .collect();

        let response = validation_failed(errors, usize::MAX);
        let body: Value = serde_json::from_slice(response.body().as_bytes().unwrap()).unwrap();
        let error = response_error(&response)
            .and_then(|error| error.downcast_ref::<RequestValidationError>())
            .unwrap();

        assert_eq!(body, json!({ "detail": error.errors() }));
    }

    #[test]
    fn equality_ignores_whether_the_errors_were_built_as_json() {
        let missing = ValidationError::at(ErrorKind::Missing, json!(["body"]), json!({}));
        let built = RequestValidationError::new(vec![missing.clone()]);
        let unbuilt = RequestValidationError::new(vec![missing]);

        assert_eq!(built.errors().len(), 1);
        assert_eq!(built, unbuilt);
    }
}
