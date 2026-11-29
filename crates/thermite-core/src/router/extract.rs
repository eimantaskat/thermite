mod form;

use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;
use std::mem;
use std::sync::Arc;

use bytes::Bytes;
use http::HeaderName;
use http::header::{CONTENT_TYPE, COOKIE};
use serde_json::error::Category;
use serde_json::{Value, json};

use super::check::{Inputs, UnknownQuery};
use super::path::PathParameters;
use crate::arguments::Arguments;
use crate::description::{BodyEncoding, Parameter, ParameterLocation};
use crate::handler::Request;
use crate::parse::{
    InputError, InputLimits, Pairs, TooManyPairs, decode_latin1, parse_cookies, parse_json,
    parse_query,
};
use crate::schema::{Field, Source};
use crate::upload::{UploadedFile, UploadedFiles};
use crate::validation::{ErrorKind, Location, ValidationError, collect_all};
use form::form_input;

// what the body gave, read on its own so that a large one can be read away from the other requests
#[derive(Default)]
pub(super) struct ReadBody {
    decoded: Option<Box<dyn Any + Send>>,
    validated: Option<Result<Value, Vec<ValidationError>>>,
    files: Vec<UploadedFile>,
}

// what the request's content type says its body is
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Content {
    Json,
    Form,
    Multipart { boundary: Option<String> },
    Other,
}

// a body that fails before its values can be validated
#[derive(Debug)]
pub(super) enum BodyRejection {
    Invalid(Vec<ValidationError>),
    // answered with 400 or 413, as `InputError::status` says
    Malformed(InputError),
}

// the query string's pairs, read only when a parameter is looked for in it
pub(super) fn read_query<'request>(
    inputs: &Inputs,
    request: &'request Request,
    limits: &InputLimits,
) -> Result<Pairs<'request>, InputError> {
    if !inputs.reads_query {
        return Ok(Vec::new());
    }
    let limit = limits.query_parameter_limit();
    parse_query(request.uri().query().unwrap_or(""), limit)
        .map_err(|TooManyPairs| InputError::TooManyQueryParameters(limit))
}

pub(super) fn read_body(
    inputs: &Inputs,
    body: &Bytes,
    content: &Content,
    limits: &InputLimits,
) -> Result<ReadBody, BodyRejection> {
    let Some(schema) = &inputs.body else {
        return Ok(ReadBody::default());
    };
    let location = Location::root("body");
    let is_json = *content == Content::Json;
    let decoded = match &inputs.encoding {
        BodyEncoding::Form => {
            let (input, files) =
                form_input(schema, body, content, limits).map_err(BodyRejection::Malformed)?;
            return Ok(ReadBody {
                decoded: None,
                validated: Some(schema.validate(input, Source::Text, &location)),
                files,
            });
        }
        BodyEncoding::Json(Some(decoder)) if !body.is_empty() && is_json => decoder.decode(body),
        BodyEncoding::Json(_) => None,
    };
    // a decoded body is valid, so only the parameters are left to report
    if decoded.is_some() {
        return Ok(ReadBody {
            decoded,
            validated: None,
            files: Vec::new(),
        });
    }
    // like FastAPI, a body that is not JSON fails on its own, before any parameter is checked
    let validated = match parse_body(body, is_json).map_err(BodyRejection::Invalid)? {
        Some(input) => schema.validate(input, body_source(is_json), &location),
        None => Err(vec![ValidationError::new(
            ErrorKind::Missing,
            &location,
            Value::Null,
        )]),
    };
    Ok(ReadBody {
        decoded: None,
        validated: Some(validated),
        files: Vec::new(),
    })
}

pub(super) fn extract_arguments(
    inputs: &Inputs,
    path_parameters: &PathParameters<'_, '_>,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    request: &Request,
    body: ReadBody,
) -> Result<Arguments, Vec<ValidationError>> {
    if inputs.parameters.is_empty() && inputs.body.is_none() {
        return Ok(Arguments::default());
    }
    let reads_cookies = inputs
        .parameters
        .iter()
        .any(|parameter| parameter.location() == ParameterLocation::Cookie);
    // the router refuses a second Cookie header before this
    let cookie_header = request
        .headers()
        .get(COOKIE)
        .filter(|_| reads_cookies)
        .map(|value| decode_latin1(value.as_bytes()));
    let cookies = cookie_header
        .as_deref()
        .map(parse_cookies)
        .unwrap_or_default();
    let validate = |parameters: &[Parameter]| {
        collect_all(parameters.iter().map(|parameter| {
            let name = parameter.field().name();
            let input = match parameter.location() {
                ParameterLocation::Path => path_parameters.get(name).map(Value::from),
                ParameterLocation::Query => query_input(parameter, query),
                ParameterLocation::Header => parameter
                    .header_name()
                    .and_then(|header_name| header_input(parameter, header_name, request)),
                ParameterLocation::Cookie => once_or_repeated(
                    cookies.iter().filter(|(found, _)| *found == name),
                    |_| true,
                    |(_, value)| Value::from(value.as_ref()),
                ),
            };
            validate_parameter(parameter, input)
        }))
    };
    let parameters = inputs.parameters.as_slice();
    let (unknown_position, mut unknown) = match &inputs.unknown_query {
        Some(unknown) => (
            unknown.position,
            unknown_query_errors(unknown, parameters, query),
        ),
        None => (parameters.len(), Vec::new()),
    };
    // the parameters are validated in three runs, with the body and the unknown query parameters between them
    let body_first = inputs.body_position < unknown_position;
    let first_cut = inputs.body_position.min(unknown_position);
    let second_cut = inputs.body_position.max(unknown_position);
    let mut validated = body.validated;
    let mut between = |collected: &mut Collected, body_turn: bool| {
        if body_turn {
            collected.add_body(validated.take())
        } else {
            collected.errors.append(&mut unknown);
            None
        }
    };
    let mut collected = Collected::default();
    collected.add(validate(&parameters[..first_cut]));
    let first = between(&mut collected, body_first);
    collected.add(validate(&parameters[first_cut..second_cut]));
    let second = between(&mut collected, !body_first);
    collected.add(validate(&parameters[second_cut..]));
    collected.finish(first.or(second), body.decoded, body.files)
}

type ParameterValue = (ParameterLocation, Arc<str>, Value);

// the values and errors of a request's inputs, in the order FastAPI reports them
#[derive(Default)]
struct Collected {
    values: Vec<ParameterValue>,
    errors: Vec<ValidationError>,
}

impl Collected {
    fn add(&mut self, result: Result<Vec<ParameterValue>, Vec<ValidationError>>) {
        match result {
            Ok(values) => self.values.extend(values),
            Err(errors) => self.errors.extend(errors),
        }
    }

    fn add_body(
        &mut self,
        validated: Option<Result<Value, Vec<ValidationError>>>,
    ) -> Option<Value> {
        match validated {
            Some(Ok(value)) => Some(value),
            Some(Err(errors)) => {
                self.errors.extend(errors);
                None
            }
            None => None,
        }
    }

    fn finish(
        self,
        validated: Option<Value>,
        decoded: Option<Box<dyn Any + Send>>,
        files: Vec<UploadedFile>,
    ) -> Result<Arguments, Vec<ValidationError>> {
        if self.errors.is_empty() {
            Ok(Arguments::new(self.values, validated, decoded)
                .with_files(UploadedFiles::new(files)))
        } else {
            Err(self.errors)
        }
    }
}

// like a form's, each once in the order sent, with its value as sent or, repeated, the list of its values
fn unknown_query_errors(
    unknown: &UnknownQuery,
    parameters: &[Parameter],
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Vec<ValidationError> {
    let mut positions: HashMap<&str, usize> = HashMap::new();
    let mut found: Vec<(&str, Value)> = Vec::new();
    for (name, value) in query {
        if unknown.knows(parameters, name) {
            continue;
        }
        let value = Value::from(value.as_ref());
        if let Some(&position) = positions.get(name.as_ref()) {
            match &mut found[position].1 {
                Value::Array(values) => values.push(value),
                first => *first = Value::Array(vec![mem::take(first), value]),
            }
        } else {
            positions.insert(name, found.len());
            found.push((name, value));
        }
    }
    let root = Location::root(ParameterLocation::Query.as_str());
    found
        .into_iter()
        .map(|(name, value)| {
            ValidationError::new(ErrorKind::ExtraForbidden, &root.member(name), value)
        })
        .collect()
}

fn validate_parameter(
    parameter: &Parameter,
    input: Option<Value>,
) -> Result<ParameterValue, Vec<ValidationError>> {
    let field = parameter.field();
    let root = Location::root(parameter.location().as_str());
    field
        .validate(input, Source::Text, &root.key(field.shared_name()), None)
        .map(|value| (parameter.location(), Arc::clone(field.shared_name()), value))
}

fn query_input(parameter: &Parameter, query: &[(Cow<'_, str>, Cow<'_, str>)]) -> Option<Value> {
    named_values(
        query,
        parameter.field(),
        |value| Value::from(value.as_ref()),
        |_| true,
        |_| true,
    )
}

// a list collects every value of a repeated name that `keep_item` keeps, a single value is the one sent if `keep_single` keeps it
fn named_values<V>(
    pairs: &[(Cow<'_, str>, V)],
    field: &Field,
    to_value: impl Fn(&V) -> Value,
    keep_single: impl Fn(&V) -> bool,
    keep_item: impl Fn(&V) -> bool,
) -> Option<Value> {
    let values = pairs
        .iter()
        .filter(|(found, _)| found == field.name())
        .map(|(_, value)| value);
    if field.schema().is_array() {
        list(values.filter(|value| keep_item(value)).map(to_value))
    } else {
        once_or_repeated(values, |value| keep_single(value), to_value)
    }
}

// a single value sent once, if `keep` keeps it; sent more than once, every value, as a list that validation refuses where one value is expected
fn once_or_repeated<V>(
    mut values: impl Iterator<Item = V>,
    keep: impl Fn(&V) -> bool,
    to_value: impl Fn(V) -> Value,
) -> Option<Value> {
    let first = values.next()?;
    match values.next() {
        None => keep(&first).then(|| to_value(first)),
        Some(second) => Some(Value::Array(
            [first, second]
                .into_iter()
                .chain(values)
                .map(to_value)
                .collect(),
        )),
    }
}

// a list collects every header of the name, as does a single value sent more than once
fn header_input(
    parameter: &Parameter,
    header_name: &HeaderName,
    request: &Request,
) -> Option<Value> {
    let values = request
        .headers()
        .get_all(header_name)
        .iter()
        .map(|value| Value::from(decode_latin1(value.as_bytes())));
    if parameter.field().schema().is_array() {
        list(values)
    } else {
        once_or_repeated(values, |_| true, |value| value)
    }
}

fn list(values: impl Iterator<Item = Value>) -> Option<Value> {
    let values: Vec<Value> = values.collect();
    (!values.is_empty()).then_some(Value::Array(values))
}

fn body_source(is_json: bool) -> Source {
    if is_json { Source::Json } else { Source::Text }
}

// FastAPI parses the body as JSON when the content type says JSON or is missing, and passes it on as text otherwise
fn parse_body(body: &[u8], is_json: bool) -> Result<Option<Value>, Vec<ValidationError>> {
    if body.is_empty() {
        return Ok(None);
    }
    if !is_json {
        return Ok(Some(Value::String(
            String::from_utf8_lossy(body).into_owned(),
        )));
    }
    parse_json(body)
        .map(Some)
        .map_err(|error| vec![json_invalid(body, &error)])
}

pub(super) fn content(request: &Request) -> Content {
    // FastAPI checks `if not content_type`, so an empty header counts as missing
    let Some(content_type) = request
        .headers()
        .get(CONTENT_TYPE)
        .filter(|value| !value.is_empty())
    else {
        return Content::Json;
    };
    let media_type = content_type
        .to_str()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if media_type == "multipart/form-data" {
        let boundary = content_type
            .to_str()
            .ok()
            .and_then(|content_type| multer::parse_boundary(content_type).ok());
        return Content::Multipart { boundary };
    }
    match media_type.strip_prefix("application/") {
        Some("x-www-form-urlencoded") => Content::Form,
        Some(subtype) if subtype == "json" || subtype.ends_with("+json") => Content::Json,
        _ => Content::Other,
    }
}

fn json_invalid(body: &[u8], error: &serde_json::Error) -> ValidationError {
    let (line, column) = (error.line(), error.column());
    let suffix = format!(" at line {line} column {column}");
    let message = error.to_string();
    let message = message.strip_suffix(&suffix).unwrap_or(&message);
    // at the end of the input serde_json points at the last byte, Python just past it
    let position = if error.classify() == Category::Eof {
        body.len()
    } else {
        byte_offset(body, line, column)
    };
    let root = Location::root("body");
    ValidationError::new(ErrorKind::JsonInvalid, &root.index(position), json!({}))
        .with_context(json!({ "error": message }))
}

// serde_json reports a line and a 1-based column, FastAPI an offset from the start
fn byte_offset(body: &[u8], line: usize, column: usize) -> usize {
    let line_start: usize = body
        .split(|&byte| byte == b'\n')
        .take(line.saturating_sub(1))
        .map(|text| text.len() + 1)
        .sum();
    line_start + column.saturating_sub(1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::any::Any;

    use bytes::Bytes;
    use http::{HeaderValue, Method};

    use super::*;
    use crate::decoder::BodyDecoder;
    use crate::description::RouteDescription;
    use crate::router::check::check_description;
    use crate::router::path::PathPattern;
    use crate::schema::{Field, Schema, UnknownFields};
    use crate::security::{ApiKeyLocation, SecuritySchemeDescription};

    fn with_headers(uri: &str, headers: &[(&'static str, &'static [u8])]) -> Request {
        let mut request = request(uri, None, "");
        for (name, value) in headers {
            request
                .headers_mut()
                .append(*name, HeaderValue::from_bytes(value).unwrap());
        }
        request
    }

    fn request(uri: &str, content_type: Option<&'static str>, body: &'static str) -> Request {
        let mut request = Request::new(Bytes::from_static(body.as_bytes()));
        *request.uri_mut() = uri.parse().unwrap();
        if let Some(content_type) = content_type {
            request
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        request
    }

    fn with_body(schema: Schema) -> RouteDescription {
        RouteDescription::new(Method::POST, "/items").body(schema)
    }

    fn inputs(description: &RouteDescription) -> Inputs {
        check_description(
            description.clone(),
            &PathPattern::parse(description.path()).unwrap(),
        )
        .unwrap()
        .inputs
    }

    fn extract(
        description: &RouteDescription,
        request: &Request,
    ) -> Result<Arguments, Vec<ValidationError>> {
        extract_at(description, &PathParameters::default(), request)
    }

    fn extract_at(
        description: &RouteDescription,
        path_parameters: &PathParameters<'_, '_>,
        request: &Request,
    ) -> Result<Arguments, Vec<ValidationError>> {
        let inputs = inputs(description);
        let limits = InputLimits::default();
        // a test that expects a malformed body or query reads it with `read_body` or `read_query` itself
        let query = read_query(&inputs, request, &limits).unwrap();
        let body = read_body(&inputs, request.body(), &content(request), &limits)
            .map_err(|rejection| invalid(rejection).unwrap())?;
        extract_arguments(&inputs, path_parameters, &query, request, body)
    }

    fn invalid(rejection: BodyRejection) -> Result<Vec<ValidationError>, InputError> {
        match rejection {
            BodyRejection::Invalid(errors) => Ok(errors),
            BodyRejection::Malformed(error) => Err(error),
        }
    }

    // takes a JSON integer as it is, and gives up on anything validation would coerce or reject
    struct Integer;

    impl BodyDecoder for Integer {
        fn decode(&self, body: &[u8]) -> Option<Box<dyn Any + Send>> {
            let integer: i64 = serde_json::from_slice(body).ok()?;
            Some(Box::new(integer))
        }
    }

    fn with_decoded_body() -> RouteDescription {
        RouteDescription::new(Method::POST, "/items").body_with_decoder(Schema::integer(), Integer)
    }

    fn decoded(arguments: &Arguments) -> Option<i64> {
        let decoded = arguments.take_decoded_body()?;
        decoded.downcast::<i64>().ok().map(|integer| *integer)
    }

    #[test]
    fn a_decoded_body_is_not_also_validated() {
        let arguments = extract(&with_decoded_body(), &request("/items", None, "42")).unwrap();

        assert_eq!(arguments.body(), None);
        assert_eq!(decoded(&arguments), Some(42));
    }

    #[test]
    fn a_body_with_constraints_is_validated_instead_of_decoded() {
        let description = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::integer().greater_than(0), Integer);

        let valid = extract(&description, &request("/items", None, "42")).unwrap();
        let invalid = extract(&description, &request("/items", None, "0"));

        assert_eq!(valid.body(), Some(&json!(42)));
        assert_eq!(decoded(&valid), None);
        assert_eq!(
            invalid.err(),
            Some(vec![
                ValidationError::at(ErrorKind::GreaterThan, json!(["body"]), json!(0))
                    .with_context(json!({"gt": 0}))
            ])
        );
    }

    struct Anything;

    impl BodyDecoder for Anything {
        fn decode(&self, _: &[u8]) -> Option<Box<dyn Any + Send>> {
            Some(Box::new(()))
        }
    }

    #[test]
    fn a_body_holding_a_date_or_time_anywhere_is_validated_instead_of_decoded() {
        let schemas = [
            Schema::date(),
            Schema::time(),
            Schema::date_time(),
            Schema::array(Schema::naive_date_time()),
            Schema::map(Schema::set(Schema::date())),
            Schema::object([Field::new("when", Schema::date())]),
        ];

        for schema in schemas {
            let description =
                RouteDescription::new(Method::POST, "/items").body_with_decoder(schema, Anything);

            let read = extract(&description, &request("/items", None, "\" 2032-04-23\""));

            assert_eq!(read.err().map(|errors| errors.len()), Some(1));
        }
        let plain = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::array(Schema::uuid()), Anything);
        let decoded = extract(&plain, &request("/items", None, "1")).unwrap();
        assert!(decoded.take_decoded_body().is_some());
    }

    #[test]
    fn a_body_the_decoder_gives_up_on_is_validated() {
        let invalid = extract(&with_decoded_body(), &request("/items", None, "\"7\""));
        let broken = extract(&with_decoded_body(), &request("/items", None, "4 2"));

        assert_eq!(
            invalid.err(),
            Some(vec![ValidationError::at(
                ErrorKind::IntType,
                json!(["body"]),
                json!("7")
            )])
        );
        assert_eq!(
            broken.err(),
            Some(json_invalid_at(2, "trailing characters"))
        );
    }

    #[test]
    fn only_a_json_body_is_decoded() {
        let text = extract(
            &with_decoded_body(),
            &request("/items", Some("text/plain"), "42"),
        )
        .unwrap();
        let empty = extract(&with_decoded_body(), &request("/items", None, ""));

        assert_eq!(text.body(), Some(&json!(42)));
        assert_eq!(decoded(&text), None);
        assert_eq!(
            empty.err(),
            Some(vec![ValidationError::at(
                ErrorKind::Missing,
                json!(["body"]),
                json!(null)
            )])
        );
    }

    #[test]
    fn a_decoded_body_leaves_only_the_parameter_errors() {
        let description =
            with_decoded_body().parameter(Parameter::query("limit", Schema::integer()));

        let errors = extract(&description, &request("/items?limit=x", None, "42"));

        assert_eq!(
            errors.err(),
            Some(vec![ValidationError::at(
                ErrorKind::IntParsing,
                json!(["query", "limit"]),
                json!("x")
            )])
        );
    }

    #[test]
    fn a_body_read_in_two_places_is_validated_instead_of_decoded() {
        let description = with_decoded_body()
            .dependency(|dependency| dependency.body_with_decoder(Schema::integer(), Integer));

        let arguments = extract(&description, &request("/items", None, "42")).unwrap();

        assert_eq!(arguments.body(), Some(&json!(42)));
        assert_eq!(decoded(&arguments), None);
    }

    fn json_invalid_at(position: usize, message: &str) -> Vec<ValidationError> {
        vec![
            ValidationError::at(ErrorKind::JsonInvalid, json!(["body", position]), json!({}))
                .with_context(json!({ "error": message })),
        ]
    }

    #[test]
    fn parses_json_bodies_by_content_type_or_without_one() {
        let description = with_body(Schema::integer());
        for content_type in [
            None,
            Some(""),
            Some("application/json"),
            Some("Application/JSON; charset=utf-8"),
            Some("application/merge-patch+json"),
        ] {
            let arguments = extract(&description, &request("/items", content_type, "5")).unwrap();

            assert_eq!(arguments.body(), Some(&json!(5)), "{content_type:?}");
        }
    }

    fn with_form(fields: impl IntoIterator<Item = Field>) -> RouteDescription {
        RouteDescription::new(Method::POST, "/login").form_body(Schema::object(fields))
    }

    const FORM: Option<&str> = Some("application/x-www-form-urlencoded");

    #[test]
    fn reads_form_fields_coerced_from_their_strings() {
        let description = with_form([
            Field::new("name", Schema::string()),
            Field::new("count", Schema::integer()),
            Field::new("tags", Schema::array(Schema::string())),
        ]);
        let body = "tags=a&name=big+anvil%21&count=3&tags=&tags=b&other=1";

        let arguments = extract(&description, &request("/login", FORM, body)).unwrap();

        assert_eq!(
            arguments.body(),
            Some(&json!({"name": "big anvil!", "count": 3, "tags": ["a", "", "b"]}))
        );
    }

    fn repeated(location: Value, values: Value) -> ValidationError {
        ValidationError::at(ErrorKind::MultipleValues, location, values)
    }

    #[test]
    fn refuses_a_single_form_field_sent_twice_even_empty() {
        let description = with_form([
            Field::new("name", Schema::string()),
            Field::new("count", Schema::integer()).optional(),
            Field::new("tags", Schema::array(Schema::string())),
        ]);
        let request = request(
            "/login",
            Some("Application/X-WWW-Form-Urlencoded; x=y"),
            "name=a&count=x&tags=t&name=b&count=&tags=u",
        );

        let errors = extract(&description, &request);

        assert_eq!(
            errors.err(),
            Some(vec![
                repeated(json!(["body", "name"]), json!(["a", "b"])),
                repeated(json!(["body", "count"]), json!(["x", ""])),
            ])
        );
    }

    #[test]
    fn refuses_a_single_multipart_field_or_file_sent_twice() {
        let request = multipart(&[
            (r#"name="title""#, b"a"),
            (r#"name="title""#, b"b"),
            (r#"name="file"; filename="a.txt""#, b"a"),
            (r#"name="file"; filename="""#, b""),
        ]);

        let errors = extract(&with_upload(), &request).err().unwrap();

        assert_eq!(
            errors,
            vec![
                repeated(json!(["body", "title"]), json!(["a", "b"])),
                repeated(
                    json!(["body", "file"]),
                    json!([
                        {"filename": "a.txt", "content_type": null, "size": 1},
                        {"filename": "", "content_type": null, "size": 0}
                    ])
                ),
            ]
        );
    }

    #[test]
    fn an_empty_form_value_is_missing_like_fastapi() {
        let required = with_form([
            Field::new("name", Schema::string()),
            Field::new("count", Schema::integer()),
        ]);
        let defaulted = with_form([
            Field::new("name", Schema::string()).with_default("guest"),
            Field::new("tags", Schema::array(Schema::string())).optional(),
        ]);

        let missing = extract(&required, &request("/login", FORM, "name=&count=3"));
        let default = extract(&defaulted, &request("/login", FORM, "name=")).unwrap();

        assert_eq!(
            missing.err(),
            Some(vec![ValidationError::at(
                ErrorKind::Missing,
                json!(["body", "name"]),
                json!({"count": "3"})
            )])
        );
        assert_eq!(
            default.body(),
            Some(&json!({"name": "guest", "tags": null}))
        );
    }

    #[test]
    fn a_body_of_another_content_type_is_an_empty_form_like_starlette() {
        let description = with_form([Field::new("name", Schema::string())]);

        for content_type in [None, Some("application/json"), Some("text/plain")] {
            let read = extract(&description, &request("/login", content_type, "name=a"));

            assert_eq!(
                read.err(),
                Some(vec![ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body", "name"]),
                    json!({})
                )]),
                "{content_type:?}"
            );
        }
    }

    #[test]
    fn a_form_forbidding_unknown_fields_refuses_each_as_fastapi_does() {
        let description = RouteDescription::new(Method::POST, "/login").form_body(
            Schema::object([Field::new("name", Schema::string())])
                .unknown_fields(UnknownFields::Forbid),
        );
        let extra = |location: &str, input: Value| {
            ValidationError::at(ErrorKind::ExtraForbidden, json!(["body", location]), input)
        };

        let urlencoded = extract(
            &description,
            &request("/login", FORM, "other=b&name=a&other=c&empty=&other=d"),
        );
        let parts = extract(
            &description,
            &multipart(&[
                (r#"name="name""#, b"a"),
                (r#"name="note""#, b"x"),
                (r#"name="upload"; filename="a.txt""#, b"hi"),
            ]),
        );
        let declared_only = extract(&description, &request("/login", FORM, "name=a"));

        assert_eq!(
            urlencoded.err(),
            Some(vec![
                extra("other", json!(["b", "c", "d"])),
                extra("empty", json!("")),
            ])
        );
        assert_eq!(
            parts.err(),
            Some(vec![
                extra("note", json!("x")),
                extra(
                    "upload",
                    json!({"filename": "a.txt", "content_type": null, "size": 2})
                ),
            ])
        );
        assert_eq!(declared_only.unwrap().body(), Some(&json!({"name": "a"})));
    }

    #[test]
    fn a_json_body_sent_as_a_form_is_text() {
        let text = extract(
            &with_body(Schema::string()),
            &request("/items", FORM, "name=a"),
        )
        .unwrap();

        assert_eq!(text.body(), Some(&json!("name=a")));
    }

    // each part is its Content-Disposition parameters and its content
    fn multipart(parts: &[(&str, &[u8])]) -> Request {
        multipart_with("multipart/form-data; boundary=XyZ", parts)
    }

    fn multipart_with(content_type: &'static str, parts: &[(&str, &[u8])]) -> Request {
        let mut body = Vec::new();
        for (disposition, content) in parts {
            body.extend_from_slice(b"--XyZ\r\nContent-Disposition: form-data; ");
            body.extend_from_slice(disposition.as_bytes());
            body.extend_from_slice(b"\r\n\r\n");
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--XyZ--\r\n");
        let mut request = Request::new(Bytes::from(body));
        *request.uri_mut() = "/upload".parse().unwrap();
        request
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        request
    }

    fn with_upload() -> RouteDescription {
        with_form([
            Field::new("title", Schema::string()),
            Field::new("file", Schema::file()),
            Field::new("extra", Schema::array(Schema::file())).with_default(json!([])),
        ])
    }

    fn marker(filename: &str, index: usize) -> Value {
        json!({"filename": filename, "content_type": null, "size": 1, "index": index})
    }

    #[test]
    fn reads_multipart_text_fields_as_it_reads_urlencoded_ones() {
        let description = with_form([
            Field::new("name", Schema::string()),
            Field::new("count", Schema::integer()).optional(),
            Field::new("tags", Schema::array(Schema::string())),
        ]);
        let request = multipart_with(
            "Multipart/Form-Data; boundary=\"XyZ\"",
            &[
                (r#"name="name""#, b"b"),
                (r#"name="tags""#, b"x"),
                (r#"name="tags""#, b""),
                (r#"name="count""#, b""),
                (r#"name="other""#, b"1"),
            ],
        );

        let arguments = extract(&description, &request).unwrap();

        assert_eq!(
            arguments.body(),
            Some(&json!({"name": "b", "count": null, "tags": ["x", ""]}))
        );
        assert!(arguments.files().is_empty());
    }

    #[test]
    fn a_file_stands_in_the_form_as_a_marker_of_it() {
        let request = multipart(&[
            (r#"name="title""#, b"t"),
            (r#"name="file"; filename="a.txt""#, b"hello"),
            (r#"name="extra"; filename="b.txt""#, b"b"),
            (r#"name="extra"; filename="c.txt""#, b"c"),
        ]);

        let arguments = extract(&with_upload(), &request).unwrap();

        let body = arguments.body().unwrap();
        assert_eq!(body["title"], json!("t"));
        let file = |marker: &Value| arguments.files().find(marker).unwrap().clone();
        assert_eq!(file(&body["file"]).content().as_ref(), b"hello");
        let extra: Vec<String> = body["extra"]
            .as_array()
            .unwrap()
            .iter()
            .map(|marker| file(marker).filename().to_owned())
            .collect();
        assert_eq!(extra, ["b.txt", "c.txt"]);
    }

    #[test]
    fn a_file_without_a_filename_is_missing_to_a_field_of_files_like_fastapi() {
        let request = multipart(&[
            (r#"name="title""#, b"t"),
            (r#"name="file"; filename="""#, b""),
            (r#"name="extra"; filename="""#, b""),
            (r#"name="extra"; filename="b.txt""#, b"b"),
        ]);

        let errors = extract(&with_upload(), &request).err().unwrap();

        assert_eq!(
            errors,
            vec![ValidationError::at(
                ErrorKind::Missing,
                json!(["body", "file"]),
                json!({"title": "t", "extra": [marker("b.txt", 2)]})
            )]
        );
    }

    #[test]
    fn a_file_is_no_text_and_text_is_no_file() {
        let request = multipart(&[
            (r#"name="title"; filename="t.txt""#, b"t"),
            (r#"name="file""#, b"not a file"),
        ]);

        let errors = extract(&with_upload(), &request).err().unwrap();

        assert_eq!(
            errors,
            vec![
                ValidationError::at(
                    ErrorKind::StringType,
                    json!(["body", "title"]),
                    marker("t.txt", 0)
                ),
                ValidationError::at(
                    ErrorKind::UploadFileType,
                    json!(["body", "file"]),
                    json!("not a file")
                )
                .with_context(json!({"error": {}})),
            ]
        );
    }

    #[test]
    fn a_urlencoded_form_holds_no_files() {
        let request = request("/upload", FORM, "title=t&file=x");

        let errors = extract(&with_upload(), &request).err().unwrap();

        assert_eq!(
            errors,
            vec![
                ValidationError::at(
                    ErrorKind::UploadFileType,
                    json!(["body", "file"]),
                    json!("x")
                )
                .with_context(json!({"error": {}}))
            ]
        );
    }

    #[test]
    fn a_malformed_multipart_body_fails_before_validation() {
        let inputs = inputs(&with_upload());
        let read = |request: &Request| {
            invalid(
                read_body(
                    &inputs,
                    request.body(),
                    &content(request),
                    &InputLimits::default(),
                )
                .err()
                .unwrap(),
            )
        };
        let no_boundary = multipart_with("multipart/form-data", &[(r#"name="title""#, b"t")]);
        let no_name = multipart(&[("x=1", b"t")]);
        let mut garbage = multipart(&[]);
        *garbage.body_mut() = Bytes::from_static(b"garbage");

        assert_eq!(read(&no_boundary), Err(InputError::MissingBoundary));
        assert_eq!(read(&no_name), Err(InputError::MissingName));
        assert_eq!(read(&garbage), Err(InputError::InvalidMultipart));
    }

    #[test]
    fn a_multipart_body_sent_to_a_json_body_is_text() {
        let text = extract(
            &with_body(Schema::string()),
            &multipart(&[(r#"name="a""#, b"1")]),
        )
        .unwrap();

        assert!(text.body().unwrap().as_str().unwrap().starts_with("--XyZ"));
    }

    #[test]
    fn passes_bodies_of_other_content_types_on_as_text() {
        let text = extract(
            &with_body(Schema::string()),
            &request("/items", Some("text/plain"), "{not json"),
        )
        .unwrap();
        let object = extract(
            &with_body(Schema::object([Field::new("a", Schema::string())])),
            &request("/items", Some("text/plain"), "{}"),
        );

        assert_eq!(text.body(), Some(&json!("{not json")));
        assert_eq!(
            object.err(),
            Some(vec![ValidationError::at(
                ErrorKind::ModelAttributesType,
                json!(["body"]),
                json!("{}")
            )])
        );
    }

    #[test]
    fn reports_where_invalid_json_stops_parsing() {
        let description =
            with_body(Schema::integer()).parameter(Parameter::query("limit", Schema::integer()));

        let errors = extract(&description, &request("/items", None, "{\n  \"a\": }"));

        assert_eq!(errors.err(), Some(json_invalid_at(9, "expected value")));
    }

    #[test]
    fn reports_a_body_cut_short_at_its_end_like_python() {
        let description = with_body(Schema::integer());

        let cut = extract(
            &description,
            &request("/items", None, r#"{"name": "anvil","#),
        );
        let blank = extract(&description, &request("/items", None, "   "));

        assert_eq!(
            cut.err(),
            Some(json_invalid_at(17, "EOF while parsing a value"))
        );
        assert_eq!(
            blank.err(),
            Some(json_invalid_at(3, "EOF while parsing a value"))
        );
    }

    #[test]
    fn refuses_a_repeated_key_in_a_json_body_where_it_repeats() {
        let description = with_body(Schema::map(Schema::integer()))
            .parameter(Parameter::query("limit", Schema::integer()));

        let errors = extract(
            &description,
            &request("/items?limit=x", None, "{\"a\": 1,\n \"a\": 2}"),
        );

        assert_eq!(errors.err(), Some(json_invalid_at(12, "duplicate key `a`")));
    }

    #[test]
    fn refuses_a_repeated_key_the_decoder_would_take() {
        let description = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::map(Schema::integer()), Anything);

        let errors = extract(
            &description,
            &request("/items", None, r#"{"a": 1, "a": 2}"#),
        );

        assert_eq!(errors.err(), Some(json_invalid_at(11, "duplicate key `a`")));
    }

    #[test]
    fn computes_offsets_across_lines() {
        assert_eq!(byte_offset(b"abc", 1, 2), 1);
        assert_eq!(byte_offset(b"ab\ncd\nef", 3, 1), 6);
    }

    #[test]
    fn reads_the_query_only_for_a_query_parameter_and_up_to_its_limit() {
        let with_query = inputs(
            &RouteDescription::new(Method::GET, "/items")
                .parameter(Parameter::query("tag", Schema::array(Schema::string()))),
        );
        let without_query = inputs(&RouteDescription::new(Method::GET, "/items"));
        let limits = InputLimits::default().with_query_parameter_limit(2);
        let at_limit = request("/items?tag=a&tag=b", None, "");
        let past_limit = request("/items?tag=a&tag=b&tag=c", None, "");

        assert_eq!(
            read_query(&with_query, &at_limit, &limits).unwrap().len(),
            2
        );
        assert_eq!(
            read_query(&with_query, &past_limit, &limits),
            Err(InputError::TooManyQueryParameters(2))
        );
        assert_eq!(
            read_query(&without_query, &past_limit, &limits),
            Ok(Vec::new())
        );
    }

    #[test]
    fn collects_repeated_query_values_for_a_list_and_refuses_them_otherwise() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("tag", Schema::array(Schema::string())))
            .parameter(Parameter::query("limit", Schema::integer()))
            .parameter(Parameter::query("q", Schema::any()).optional());

        let arguments = extract(
            &description,
            &request("/items?tag=a&limit=1&tag=b", None, ""),
        )
        .unwrap();
        let refused = extract(
            &description,
            &request("/items?tag=a&limit=1&q=&limit=x&q=s", None, ""),
        );

        assert_eq!(arguments.query("tag"), Some(&json!(["a", "b"])));
        assert_eq!(arguments.query("limit"), Some(&json!(1)));
        assert_eq!(
            refused.err(),
            Some(vec![
                repeated(json!(["query", "limit"]), json!(["1", "x"])),
                repeated(json!(["query", "q"]), json!(["", "s"])),
            ])
        );
    }

    #[test]
    fn matches_header_names_in_any_case_and_decodes_values_as_latin_1() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::header("X-Token", Schema::string()))
            .parameter(Parameter::header("x-tag", Schema::array(Schema::string())))
            .parameter(Parameter::header("x-missing", Schema::array(Schema::string())).optional());

        let arguments = extract(
            &description,
            &with_headers(
                "/items",
                &[("x-token", b"caf\xe9"), ("x-tag", b"a, b"), ("x-tag", b"c")],
            ),
        )
        .unwrap();

        assert_eq!(arguments.header("X-Token"), Some(&json!("caf\u{e9}")));
        assert_eq!(arguments.header("x-tag"), Some(&json!(["a, b", "c"])));
        assert_eq!(arguments.header("x-missing"), Some(&json!(null)));
    }

    #[test]
    fn refuses_a_single_header_sent_twice() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::header("x-token", Schema::string()));

        let refused = extract(
            &description,
            &with_headers("/items", &[("x-token", b"a"), ("X-Token", b"")]),
        );

        assert_eq!(
            refused.err(),
            Some(vec![repeated(
                json!(["header", "x-token"]),
                json!(["a", ""])
            )])
        );
    }

    #[test]
    fn reads_cookies_and_refuses_one_set_twice() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::cookie("session", Schema::string()))
            .parameter(Parameter::cookie("theme", Schema::string()).with_default("light"));
        let cookies = |header: &'static [u8]| with_headers("/items", &[("cookie", header)]);

        let arguments = extract(&description, &cookies(b"session=\"b c\"; other=1")).unwrap();
        let refused = extract(&description, &cookies(b"session=a; theme=dark; session="));

        assert_eq!(arguments.cookie("session"), Some(&json!("b c")));
        assert_eq!(arguments.cookie("theme"), Some(&json!("light")));
        assert_eq!(
            refused.err(),
            Some(vec![repeated(
                json!(["cookie", "session"]),
                json!(["a", ""])
            )])
        );
    }

    #[test]
    fn reports_the_body_errors_of_a_dependency_in_its_place() {
        let description = RouteDescription::new(Method::POST, "/items")
            .parameter(Parameter::query("limit", Schema::integer()))
            .dependency(|dependency| {
                dependency
                    .parameter(Parameter::header("x-key", Schema::string()))
                    .body(Schema::integer())
            });

        let errors = extract(&description, &request("/items?limit=x", None, "\"text\""));

        assert_eq!(
            errors.err(),
            Some(vec![
                ValidationError::at(ErrorKind::Missing, json!(["header", "x-key"]), json!(null)),
                ValidationError::at(ErrorKind::IntType, json!(["body"]), json!("text")),
                ValidationError::at(ErrorKind::IntParsing, json!(["query", "limit"]), json!("x")),
            ])
        );
    }

    #[test]
    fn reports_errors_by_location_then_body_errors() {
        let description = RouteDescription::new(Method::POST, "/items/{id}")
            .parameter(Parameter::cookie("session", Schema::string()))
            .parameter(Parameter::header("x-count", Schema::integer()))
            .parameter(Parameter::query("tag", Schema::array(Schema::string())))
            .parameter(Parameter::path("id", Schema::integer()))
            .body(Schema::string());
        let path_parameters = PathParameters::from_pairs([("id", "x")]);

        let errors = extract_at(
            &description,
            &path_parameters,
            &request("/items/x", None, ""),
        );

        assert_eq!(
            errors.err(),
            Some(vec![
                ValidationError::at(ErrorKind::IntParsing, json!(["path", "id"]), json!("x")),
                ValidationError::at(ErrorKind::Missing, json!(["query", "tag"]), json!(null)),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["header", "x-count"]),
                    json!(null)
                ),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["cookie", "session"]),
                    json!(null)
                ),
                ValidationError::at(ErrorKind::Missing, json!(["body"]), json!(null)),
            ])
        );
    }

    fn extra_query(name: &str, input: Value) -> ValidationError {
        ValidationError::at(ErrorKind::ExtraForbidden, json!(["query", name]), input)
    }

    fn not_an_integer(location: Value, input: &str) -> ValidationError {
        ValidationError::at(ErrorKind::IntParsing, location, json!(input))
    }

    #[test]
    fn refuses_query_parameters_nothing_declares_as_fastapi_does() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("limit", Schema::integer()).with_default(10))
            .parameter(Parameter::query("tag", Schema::array(Schema::string())).optional())
            .forbid_unknown_query_parameters();

        let refused = extract(
            &description,
            &request("/items?limit=x&b=1&a=&b=2&tag=t&c&=v&b=3", None, ""),
        );
        let declared_only = extract(&description, &request("/items?tag=a&tag=b", None, ""));

        assert_eq!(
            refused.err(),
            Some(vec![
                not_an_integer(json!(["query", "limit"]), "x"),
                extra_query("b", json!(["1", "2", "3"])),
                extra_query("a", json!("")),
                extra_query("c", json!("")),
                extra_query("", json!("v")),
            ])
        );
        assert!(declared_only.is_ok());
    }

    #[test]
    fn unknown_query_parameters_follow_the_last_query_parameter_and_come_before_the_body() {
        let description = RouteDescription::new(Method::POST, "/items")
            .parameter(Parameter::header("x-token", Schema::string()))
            .parameter(Parameter::query("limit", Schema::integer()))
            .body(Schema::object([Field::new("name", Schema::string())]))
            .forbid_unknown_query_parameters();

        let refused = extract(
            &description,
            &request("/items?limit=x&zz=1", None, r#"{"nope": 1}"#),
        );

        assert_eq!(
            refused.err(),
            Some(vec![
                not_an_integer(json!(["query", "limit"]), "x"),
                extra_query("zz", json!("1")),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["header", "x-token"]),
                    json!(null)
                ),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body", "name"]),
                    json!({"nope": 1})
                ),
            ])
        );
    }

    #[test]
    fn unknown_query_parameters_follow_a_query_parameter_declared_after_the_body() {
        let description = RouteDescription::new(Method::POST, "/items")
            .dependency(|dependency| dependency.body(Schema::integer()))
            .parameter(Parameter::query("limit", Schema::integer()))
            .parameter(Parameter::header("x-token", Schema::string()))
            .forbid_unknown_query_parameters();

        let refused = extract(&description, &request("/items?limit=x&zz=1", None, "true"));

        assert_eq!(
            refused.err(),
            Some(vec![
                ValidationError::at(ErrorKind::IntType, json!(["body"]), json!(true)),
                not_an_integer(json!(["query", "limit"]), "x"),
                extra_query("zz", json!("1")),
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["header", "x-token"]),
                    json!(null)
                ),
            ])
        );
    }

    #[test]
    fn a_route_without_query_parameters_puts_unknown_ones_before_the_body_or_last() {
        let with_body = RouteDescription::new(Method::POST, "/items")
            .parameter(Parameter::header("x-token", Schema::string()).optional())
            .body(Schema::integer())
            .forbid_unknown_query_parameters();
        let without_body = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::header("x-token", Schema::string()))
            .forbid_unknown_query_parameters();

        let refused_with_body = extract(&with_body, &request("/items?a=1", None, "true"));
        let refused_without_body = extract(&without_body, &request("/items?a=1", None, ""));

        assert_eq!(
            refused_with_body.err(),
            Some(vec![
                extra_query("a", json!("1")),
                ValidationError::at(ErrorKind::IntType, json!(["body"]), json!(true)),
            ])
        );
        assert_eq!(
            refused_without_body.err(),
            Some(vec![
                ValidationError::at(
                    ErrorKind::Missing,
                    json!(["header", "x-token"]),
                    json!(null)
                ),
                extra_query("a", json!("1")),
            ])
        );
    }

    #[test]
    fn knows_the_query_parameters_of_dependencies_and_api_keys_of_the_route() {
        let description = RouteDescription::new(Method::GET, "/items")
            .dependency(|dependency| {
                dependency
                    .parameter(Parameter::query("page", Schema::integer()).optional())
                    .forbid_unknown_query_parameters()
            })
            .parameter(Parameter::query("q", Schema::string()).optional())
            .security(SecuritySchemeDescription::api_key(
                ApiKeyLocation::Query,
                "key",
            ));

        let known = extract(&description, &request("/items?page=2&key=k&q=s", None, ""));
        let refused = extract(&description, &request("/items?q=s&Key=k", None, ""));

        assert!(known.is_ok());
        assert_eq!(refused.err(), Some(vec![extra_query("Key", json!("k"))]));
    }

    #[test]
    fn a_dependency_of_a_dependency_forbidding_makes_the_route_forbid() {
        let description = RouteDescription::new(Method::GET, "/items").dependency(|outer| {
            outer.dependency(|inner| {
                inner
                    .parameter(Parameter::query("page", Schema::integer()).optional())
                    .forbid_unknown_query_parameters()
            })
        });

        let refused = extract(&description, &request("/items?page=2&other=1", None, ""));

        assert_eq!(refused.err(), Some(vec![extra_query("other", json!("1"))]));
    }

    #[test]
    fn a_route_not_forbidding_unknown_query_parameters_ignores_them() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("q", Schema::string()).optional());

        assert!(extract(&description, &request("/items?other=1", None, "")).is_ok());
    }
}
