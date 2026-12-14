mod form;

use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;
use std::mem;
use std::panic::resume_unwind;
use std::sync::Arc;

use bytes::Bytes;
use http::header::{CONTENT_TYPE, COOKIE};
use http::{HeaderMap, HeaderName};
use serde_json::error::Category;
use serde_json::{Value, json};

use super::check::{Inputs, QueryUse, UnknownQuery};
use super::path::PathParameters;
use crate::arguments::Arguments;
use crate::description::{BodyEncoding, BodyPresence, Parameter, ParameterLocation};
use crate::handler::Request;
use crate::parse::{
    Expected, InputError, InputLimits, Pairs, PairsError, TextPart, builds_numbers, check_query,
    cut_duplicate_key, decode_latin1, parse_cookies, parse_json, parse_query,
};
#[cfg(feature = "multipart")]
use crate::parse::{MultipartError, parse_multipart};
#[cfg(feature = "multipart")]
use crate::request_body::{BodyChunks, BodyRefusal, UnreadBody};
#[cfg(feature = "multipart")]
use crate::schema::Schema;
use crate::schema::{Field, Source, echo_unknown};
#[cfg(feature = "multipart")]
use crate::upload::{SpoolStore, UploadedFile, UploadedFiles, Uploads};
use crate::validation::{ErrorKind, ErrorReport, Location, ValidationError, collect_all, cut_to};
use form::form_input;
#[cfg(feature = "multipart")]
use form::multipart_input;

// a body this large takes long enough to read that the other requests on its worker would wait for it
const LARGE_BODY: usize = 64 * 1024;

// what the body gave, read on its own so that a large one can be read away from the other requests
#[derive(Default)]
pub(super) struct ReadBody {
    decoded: Option<Box<dyn Any + Send>>,
    validated: Option<Result<Value, Vec<ValidationError>>>,
    #[cfg(feature = "multipart")]
    files: Vec<UploadedFile>,
}

// what the request's content type says its body is
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Content {
    Json,
    Form,
    #[cfg(feature = "multipart")]
    Multipart {
        boundary: Option<String>,
    },
    // none, or one the router reads no body from
    Other,
}

// a body that fails before its values can be validated
#[derive(Debug)]
pub(super) enum BodyRejection {
    Invalid(Vec<ValidationError>),
    // answered with 400, 413 or 415, as `InputError::status` says
    Malformed(InputError),
    // the body beneath a multipart form, or the disk its files went to, failed as it was read
    #[cfg(feature = "multipart")]
    Refused(BodyRefusal),
}

#[cfg(feature = "multipart")]
impl From<MultipartError> for BodyRejection {
    fn from(error: MultipartError) -> Self {
        match error {
            MultipartError::Input(error) => Self::Malformed(error),
            MultipartError::Body(refusal) => Self::Refused(refusal),
        }
    }
}

// the query string's pairs, read only when a parameter is looked for in it
pub(super) fn read_query<'request>(
    inputs: &Inputs,
    request: &'request Request,
    limits: &InputLimits,
) -> Result<Pairs<'request>, InputError> {
    let query = request.uri().query().unwrap_or("");
    match inputs.query {
        QueryUse::None => Ok(Vec::new()),
        QueryUse::KeyOnly => check_query(query)
            .map(|()| Vec::new())
            .map_err(|error| InputError::encoding(error, TextPart::Query)),
        QueryUse::Parameters => {
            let limit = limits.query_parameter_limit();
            parse_query(query, limit).map_err(|error| match error {
                PairsError::TooMany => InputError::TooManyQueryParameters(limit),
                PairsError::Encoding(error) => InputError::encoding(error, TextPart::Query),
            })
        }
    }
}

// None when the runtime shut down before the body was read
pub(super) async fn read_body(
    inputs: &Arc<Inputs>,
    request: &Request,
    limits: &InputLimits,
    #[cfg(feature = "multipart")] uploads: Option<&Uploads>,
    #[cfg(feature = "multipart")] body_limit: Option<usize>,
) -> Option<Result<ReadBody, BodyRejection>> {
    let content = content(request.headers());
    #[cfg(feature = "multipart")]
    if let (Some(schema), BodyEncoding::Form, Content::Multipart { boundary }) =
        (&inputs.body, &inputs.encoding, &content)
    {
        // a form read as it arrives is held to this route's limit too, which the server may not have known
        let unread = UnreadBody::take_from(request)
            .map(|chunks| chunks.limited(body_limit.unwrap_or(usize::MAX), None).0);
        if unread.is_some() || request.body().len() < LARGE_BODY {
            let chunks = unread
                .unwrap_or_else(|| BodyChunks::from_bytes(request.body().clone(), usize::MAX));
            let read = read_multipart(schema, chunks, boundary.as_deref(), limits, uploads);
            return Some(read.await);
        }
        // a large form the server read whole, as one a middleware rebuilt, is read away from the other requests as any large body is
        let (schema, boundary, limits) = (schema.clone(), boundary.clone(), *limits);
        let (uploads, body) = (uploads.cloned(), request.body().clone());
        let runtime = tokio::runtime::Handle::current();
        return away_from_requests(move || {
            let chunks = BodyChunks::from_bytes(body, usize::MAX);
            let read = read_multipart(
                &schema,
                chunks,
                boundary.as_deref(),
                &limits,
                uploads.as_ref(),
            );
            runtime.block_on(read)
        })
        .await;
    }
    if inputs.body.is_none() || request.body().len() < LARGE_BODY {
        return Some(read_whole_body(inputs, request.body(), &content, limits));
    }
    let limits = *limits;
    let inputs = Arc::clone(inputs);
    let body = request.body().clone();
    away_from_requests(move || read_whole_body(&inputs, &body, &content, &limits)).await
}

// on a blocking thread; None when the runtime shut down first
async fn away_from_requests<T: Send + 'static>(
    reading: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    match tokio::task::spawn_blocking(reading).await {
        Ok(read) => Some(read),
        // a decoder that panicked fails the request as it would have on the worker
        Err(error) => match error.try_into_panic() {
            Ok(payload) => resume_unwind(payload),
            Err(_cancelled) => None,
        },
    }
}

// read part by part as the body arrives, whether the server left it unread or read it whole
#[cfg(feature = "multipart")]
async fn read_multipart(
    schema: &Schema,
    chunks: BodyChunks,
    boundary: Option<&str>,
    limits: &InputLimits,
    uploads: Option<&Uploads>,
) -> Result<ReadBody, BodyRejection> {
    let store = uploads.map(SpoolStore::new);
    let parts = parse_multipart(chunks, boundary, limits, store).await?;
    let input = multipart_input(schema, parts);
    let location = Location::root_within("body", limits.error_location_size_limit());
    Ok(ReadBody {
        validated: Some(schema.validate(
            input.value,
            Source::Text,
            &location,
            &error_report(limits),
        )),
        files: input.files,
        ..ReadBody::default()
    })
}

fn read_whole_body(
    inputs: &Inputs,
    body: &Bytes,
    content: &Content,
    limits: &InputLimits,
) -> Result<ReadBody, BodyRejection> {
    let Some(schema) = &inputs.body else {
        return Ok(ReadBody::default());
    };
    let location = Location::root_within("body", limits.error_location_size_limit());
    let report = error_report(limits);
    let decoder = match &inputs.encoding {
        BodyEncoding::Form => {
            let input =
                form_input(schema, body, content, limits).map_err(BodyRejection::Malformed)?;
            return Ok(ReadBody {
                validated: Some(schema.validate(input.value, Source::Text, &location, &report)),
                #[cfg(feature = "multipart")]
                files: input.files,
                ..ReadBody::default()
            });
        }
        BodyEncoding::Json(decoder) => decoder,
    };
    // an empty body is no body, whatever its content type says
    if body.is_empty() {
        if inputs.body_presence == BodyPresence::Optional {
            return Ok(ReadBody::default());
        }
        return Ok(ReadBody {
            validated: Some(Err(vec![ValidationError::new(
                ErrorKind::Missing,
                &location,
                Value::Null,
            )])),
            ..ReadBody::default()
        });
    }
    if *content != Content::Json {
        return Err(BodyRejection::Malformed(InputError::UnsupportedMediaType(
            Expected::Json,
        )));
    }
    // a decoded body is valid, so only the parameters are left to report; under serde_json's `arbitrary_precision`
    // a decoder meets each float as a map, which no schema can tell from an object, so validation reads every body
    if let Some(decoded) = decoder
        .as_ref()
        .filter(|_| builds_numbers())
        .and_then(|decoder| decoder.decode(body, schema))
    {
        return Ok(ReadBody {
            decoded: Some(decoded),
            ..ReadBody::default()
        });
    }
    // like FastAPI, a body that is not JSON fails on its own, before any parameter is checked
    let input = parse_json(body)
        .map_err(|error| BodyRejection::Invalid(vec![json_invalid(body, &error, limits)]))?;
    Ok(ReadBody {
        validated: Some(schema.validate(input, Source::Json, &location, &report)),
        ..ReadBody::default()
    })
}

pub(super) fn extract_arguments(
    inputs: &Inputs,
    path_parameters: &PathParameters<'_, '_>,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
    request: &Request,
    body: ReadBody,
    limits: &InputLimits,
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
    let report = error_report(limits);
    let validate = |parameters: &[Parameter]| {
        collect_all(parameters.iter().map(|parameter| {
            let name = parameter.field().name();
            let input = match parameter.location() {
                ParameterLocation::Path => path_parameters
                    .get(name)
                    .map(|text| parameter.field().schema().text_input(text)),
                ParameterLocation::Query => query_input(parameter, query),
                ParameterLocation::Header => parameter
                    .header_name()
                    .and_then(|header_name| header_input(parameter, header_name, request)),
                ParameterLocation::Cookie => once_or_repeated(
                    cookies.iter().filter(|(found, _)| *found == name),
                    |_| true,
                    |(_, value)| parameter.field().schema().text_input(value),
                    |(_, value)| Value::from(value.as_ref()),
                ),
            };
            validate_parameter(parameter, input, &report)
        }))
    };
    let parameters = inputs.parameters.as_slice();
    let (unknown_position, mut unknown) = match &inputs.unknown_query {
        Some(unknown) => (
            unknown.position,
            unknown_query_errors(unknown, parameters, query, limits),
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
    let arguments = collected.finish(first.or(second), body.decoded)?;
    #[cfg(feature = "multipart")]
    let arguments = arguments.with_files(UploadedFiles::new(body.files));
    Ok(arguments)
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
    ) -> Result<Arguments, Vec<ValidationError>> {
        if self.errors.is_empty() {
            Ok(Arguments::new(self.values, validated, decoded))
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
    limits: &InputLimits,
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
    let root = Location::root_within(
        ParameterLocation::Query.as_str(),
        limits.error_location_size_limit(),
    );
    found
        .into_iter()
        .map(|(name, value)| {
            let echoed = echo_unknown(&value, limits.error_input_size_limit());
            ValidationError::new(ErrorKind::ExtraForbidden, &root.member(name), echoed)
        })
        .collect()
}

fn validate_parameter(
    parameter: &Parameter,
    input: Option<Value>,
    report: &ErrorReport,
) -> Result<ParameterValue, Vec<ValidationError>> {
    let field = parameter.field();
    let root = Location::root(parameter.location().as_str());
    let location = root.key(field.shared_name());
    // only a value sent once is read as an integer, and a number copies without allocating
    let read_from_text = match &input {
        Some(Value::Number(number)) => Some(number.clone()),
        _ => None,
    };
    field
        .validate(input, Source::Text, &location, None, report)
        .map(|value| (parameter.location(), Arc::clone(field.shared_name()), value))
        .map_err(|mut errors| {
            // the grammar takes no `+`, leading zero or `-0`, so the integer prints back as the text sent
            if let Some(number) = read_from_text {
                let sent = Value::String(number.to_string());
                let echoed = echo_unknown(&sent, report.input_size_limit());
                for error in &mut errors {
                    error.set_input(echoed.clone());
                }
            }
            errors
        })
}

fn error_report(limits: &InputLimits) -> ErrorReport {
    ErrorReport::new(limits.error_limit(), limits.error_input_size_limit())
}

fn query_input(parameter: &Parameter, query: &[(Cow<'_, str>, Cow<'_, str>)]) -> Option<Value> {
    named_values(
        query,
        parameter.field(),
        |value| parameter.field().schema().text_input(value),
        |value| Value::from(value.as_ref()),
        |_| true,
        |_| true,
    )
}

// a list collects every value of a repeated name that `keep_item` keeps, a single value is the one sent if `keep_single` keeps it;
// `to_single` reads a value sent once, `to_value` each of several
fn named_values<V>(
    pairs: &[(Cow<'_, str>, V)],
    field: &Field,
    to_single: impl Fn(&V) -> Value,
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
        once_or_repeated(values, |value| keep_single(value), to_single, to_value)
    }
}

// a single value sent once, if `keep` keeps it; sent more than once, every value, as a list that validation refuses where one value is expected
fn once_or_repeated<V>(
    mut values: impl Iterator<Item = V>,
    keep: impl Fn(&V) -> bool,
    to_single: impl Fn(V) -> Value,
    to_value: impl Fn(V) -> Value,
) -> Option<Value> {
    let first = values.next()?;
    match values.next() {
        None => keep(&first).then(|| to_single(first)),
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
        once_or_repeated(values, |_| true, |value| value, |value| value)
    }
}

fn list(values: impl Iterator<Item = Value>) -> Option<Value> {
    let values: Vec<Value> = values.collect();
    (!values.is_empty()).then_some(Value::Array(values))
}

// a missing content type is another, the router having refused a second one
pub(super) fn content(headers: &HeaderMap) -> Content {
    let Some(content_type) = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return Content::Other;
    };
    let mut parts = content_type.split(';');
    let media_type = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    // without the feature it is one more media type the router reads no body from
    #[cfg(feature = "multipart")]
    if media_type == "multipart/form-data" {
        let boundary = multer::parse_boundary(content_type).ok();
        return Content::Multipart { boundary };
    }
    if !is_utf8_or_unstated(parts) {
        return Content::Other;
    }
    match media_type.strip_prefix("application/") {
        Some("x-www-form-urlencoded") => Content::Form,
        Some(subtype) if is_json(subtype) => Content::Json,
        _ => Content::Other,
    }
}

fn is_json(subtype: &str) -> bool {
    subtype == "json"
        || subtype
            .strip_suffix("+json")
            .is_some_and(|name| !name.is_empty())
}

// JSON is UTF-8 (RFC 8259) and urlencoded forms are read as UTF-8, so another charset can't be read
fn is_utf8_or_unstated<'text>(mut parameters: impl Iterator<Item = &'text str>) -> bool {
    parameters.all(|parameter| {
        let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|quoted| quoted.strip_suffix('"'))
            .unwrap_or(value);
        !name.trim().eq_ignore_ascii_case("charset") || value.eq_ignore_ascii_case("utf-8")
    })
}

fn json_invalid(body: &[u8], error: &serde_json::Error, limits: &InputLimits) -> ValidationError {
    let (line, column) = (error.line(), error.column());
    let suffix = format!(" at line {line} column {column}");
    let message = error.to_string();
    let message = message.strip_suffix(&suffix).unwrap_or(&message);
    let message = cut_duplicate_key(message, |key| {
        cut_to(key, limits.error_location_size_limit())
    });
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
    use futures_util::FutureExt;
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

    fn json_request(uri: &str, body: &'static str) -> Request {
        request(uri, Some("application/json"), body)
    }

    fn with_body(schema: Schema) -> RouteDescription {
        RouteDescription::new(Method::POST, "/items").body(schema)
    }

    fn inputs(description: &RouteDescription) -> Arc<Inputs> {
        let checked = check_description(
            description.clone(),
            &PathPattern::parse(description.path()).unwrap(),
        );
        Arc::new(checked.unwrap().inputs)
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
        extract_within(
            description,
            path_parameters,
            request,
            InputLimits::default(),
        )
    }

    fn extract_within(
        description: &RouteDescription,
        path_parameters: &PathParameters<'_, '_>,
        request: &Request,
        limits: InputLimits,
    ) -> Result<Arguments, Vec<ValidationError>> {
        let inputs = inputs(description);
        // a test that expects a malformed body or query reads it with `read_body` or `read_query` itself
        let query = read_query(&inputs, request, &limits).unwrap();
        let body =
            read_now(&inputs, request, &limits).map_err(|rejection| invalid(rejection).unwrap())?;
        extract_arguments(&inputs, path_parameters, &query, request, body, &limits)
    }

    // the bodies here are small and in memory, so reading them never waits
    fn read_now(
        inputs: &Arc<Inputs>,
        request: &Request,
        limits: &InputLimits,
    ) -> Result<ReadBody, BodyRejection> {
        read_body(
            inputs,
            request,
            limits,
            #[cfg(feature = "multipart")]
            None,
            #[cfg(feature = "multipart")]
            None,
        )
        .now_or_never()
        .unwrap()
        .unwrap()
    }

    fn invalid(rejection: BodyRejection) -> Result<Vec<ValidationError>, InputError> {
        match rejection {
            BodyRejection::Invalid(errors) => Ok(errors),
            BodyRejection::Malformed(error) => Err(error),
            #[cfg(feature = "multipart")]
            BodyRejection::Refused(refusal) => unreachable!("a body in memory is never {refusal}"),
        }
    }

    // takes a JSON integer as it is, and gives up on anything validation would coerce or reject
    struct Integer;

    impl BodyDecoder for Integer {
        fn decode(&self, body: &[u8], _: &Schema) -> Option<Box<dyn Any + Send>> {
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

    // under serde_json's `arbitrary_precision` no body is decoded, so these hold whatever its features
    #[test]
    fn a_decoded_body_is_not_also_validated() {
        let arguments = extract(&with_decoded_body(), &json_request("/items", "42")).unwrap();

        assert_eq!(arguments.body().is_none(), builds_numbers());
        assert_eq!(decoded(&arguments), builds_numbers().then_some(42));
    }

    #[test]
    fn a_body_with_constraints_is_validated_instead_of_decoded() {
        let description = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::integer().greater_than(0), Integer);

        let valid = extract(&description, &json_request("/items", "42")).unwrap();
        let invalid = extract(&description, &json_request("/items", "0"));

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

    // checks the schema through `deserialize_checked`, so the core keeps it whatever the schema holds
    struct CheckedInteger;

    impl BodyDecoder for CheckedInteger {
        fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
            let integer: i64 = crate::deserialize_checked(schema, body)?;
            Some(Box::new(integer))
        }

        fn checks_schema(&self) -> bool {
            true
        }
    }

    struct CheckedValue;

    impl BodyDecoder for CheckedValue {
        fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
            let value: Value = crate::deserialize_checked(schema, body)?;
            Some(Box::new(value))
        }

        fn checks_schema(&self) -> bool {
            true
        }
    }

    // the value a handler reads, decoded or validated
    fn read_value(arguments: &Arguments) -> Option<Value> {
        match arguments.take_decoded_body() {
            Some(decoded) => decoded.downcast::<Value>().ok().map(|value| *value),
            None => arguments.body().cloned(),
        }
    }

    // under serde_json's `arbitrary_precision` a decoder would read numbers validation refuses or reads otherwise
    #[test]
    fn a_body_answers_alike_with_or_without_a_decoder() {
        let decoding = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::any(), CheckedValue);
        let validating = with_body(Schema::any());
        // near f64's largest value serde_json's reader and an exactly rounded one part, one way then the other
        for (body, refused) in [
            ("[1e400]", true),
            (r#"{"a": [-1e999]}"#, true),
            ("[1.7976931348623158e308]", true),
            ("[1.79769313486231581e308]", false),
            ("[2.5, 1e2, -0, 18446744073709551616]", false),
        ] {
            let decoded = extract(&decoding, &owned_json_request(body.to_owned()));
            let validated = extract(&validating, &owned_json_request(body.to_owned()));

            assert_eq!(
                decoded.as_ref().map(read_value).map_err(Clone::clone),
                validated.as_ref().map(read_value).map_err(Clone::clone),
                "{body}"
            );
            assert_eq!(validated.is_err(), refused, "{body}");
        }
    }

    #[test]
    fn a_decoder_checking_the_schema_reads_a_body_with_constraints() {
        let description = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::integer().greater_than(0), CheckedInteger);

        let valid = extract(&description, &json_request("/items", "42")).unwrap();
        let invalid = extract(&description, &json_request("/items", "0"));

        assert_eq!(valid.body().is_none(), builds_numbers());
        assert_eq!(decoded(&valid), builds_numbers().then_some(42));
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
        fn decode(&self, _: &[u8], _: &Schema) -> Option<Box<dyn Any + Send>> {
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

            let read = extract(&description, &json_request("/items", "\" 2032-04-23\""));

            assert_eq!(read.err().map(|errors| errors.len()), Some(1));
        }
        let plain = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::array(Schema::uuid()), Anything);
        let decoded = extract(&plain, &json_request("/items", "1"));
        assert_eq!(
            decoded.is_ok_and(|arguments| arguments.take_decoded_body().is_some()),
            builds_numbers()
        );
    }

    #[test]
    fn a_body_the_decoder_gives_up_on_is_validated() {
        let invalid = extract(&with_decoded_body(), &json_request("/items", "\"7\""));
        let broken = extract(&with_decoded_body(), &json_request("/items", "4 2"));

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
    fn an_empty_body_is_missing_before_a_decoder_sees_it() {
        let empty = extract(&with_decoded_body(), &json_request("/items", ""));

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

        let errors = extract(&description, &json_request("/items?limit=x", "42"));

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

        let arguments = extract(&description, &json_request("/items", "42")).unwrap();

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
    fn parses_json_bodies_under_a_json_media_type_in_utf8() {
        let description = with_body(Schema::integer());
        for content_type in [
            "application/json",
            "Application/JSON; charset=utf-8",
            "application/json;charset=\"UTF-8\"",
            "application/json; version=2",
            "application/merge-patch+json",
        ] {
            let arguments =
                extract(&description, &request("/items", Some(content_type), "5")).unwrap();

            assert_eq!(arguments.body(), Some(&json!(5)), "{content_type}");
        }
    }

    fn read(description: &RouteDescription, request: &Request) -> Result<ReadBody, BodyRejection> {
        read_now(&inputs(description), request, &InputLimits::default())
    }

    fn malformed(description: &RouteDescription, request: &Request) -> Option<InputError> {
        match read(description, request) {
            Err(BodyRejection::Malformed(error)) => Some(error),
            Ok(_) | Err(BodyRejection::Invalid(_)) => None,
            #[cfg(feature = "multipart")]
            Err(BodyRejection::Refused(_)) => None,
        }
    }

    #[test]
    fn refuses_a_json_body_sent_without_a_json_media_type_or_in_another_charset() {
        let unsupported = InputError::UnsupportedMediaType(Expected::Json);
        for description in [with_body(Schema::integer()), with_decoded_body()] {
            for content_type in [
                None,
                Some(""),
                Some("text/plain"),
                Some("application/x-www-form-urlencoded"),
                Some("multipart/form-data; boundary=XyZ"),
                Some("application/jsonx"),
                Some("text/json"),
                Some("application/json; charset=latin1"),
                Some("application/json; charset=utf8"),
                Some("application/json; charset=\"utf-8"),
                Some("application/json; charset=\"\"utf-8\"\""),
                Some("application/+json"),
            ] {
                assert_eq!(
                    malformed(&description, &request("/items", content_type, "5")),
                    Some(unsupported),
                    "{content_type:?}"
                );
            }
        }
        let mut not_ascii = request("/items", None, "5");
        not_ascii.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_bytes(b"application/json; x=\xe9").unwrap(),
        );
        assert_eq!(
            malformed(&with_body(Schema::integer()), &not_ascii),
            Some(unsupported)
        );
    }

    #[test]
    fn an_empty_body_is_missing_whatever_its_media_type() {
        let description = with_body(Schema::integer());
        for content_type in [None, Some("text/plain"), Some("application/json")] {
            assert_eq!(
                extract(&description, &request("/items", content_type, "")).err(),
                Some(vec![ValidationError::at(
                    ErrorKind::Missing,
                    json!(["body"]),
                    json!(null)
                )]),
                "{content_type:?}"
            );
        }
    }

    fn with_optional_body() -> RouteDescription {
        RouteDescription::new(Method::POST, "/items")
            .optional_body_with_decoder(Schema::integer(), Integer)
            .parameter(Parameter::query("limit", Schema::integer()).optional())
    }

    #[test]
    fn an_empty_body_is_no_body_where_the_body_is_optional_whatever_its_media_type() {
        for content_type in [None, Some("text/plain"), Some("application/json")] {
            let arguments =
                extract(&with_optional_body(), &request("/items", content_type, "")).unwrap();

            assert_eq!(arguments.body(), None, "{content_type:?}");
            assert_eq!(decoded(&arguments), None, "{content_type:?}");
        }
    }

    #[test]
    fn an_optional_body_that_is_sent_is_read_like_a_required_one() {
        let description = with_optional_body();

        let sent = extract(&description, &json_request("/items", "42")).unwrap();
        let null = extract(&description, &json_request("/items", "null"));
        let broken = extract(&description, &json_request("/items", "4 2"));

        assert_eq!(decoded(&sent), builds_numbers().then_some(42));
        assert_eq!(
            null.err(),
            Some(vec![ValidationError::at(
                ErrorKind::IntType,
                json!(["body"]),
                json!(null)
            )])
        );
        assert_eq!(
            broken.err(),
            Some(json_invalid_at(2, "trailing characters"))
        );
        assert_eq!(
            malformed(&description, &request("/items", Some("text/plain"), "42")),
            Some(InputError::UnsupportedMediaType(Expected::Json))
        );
    }

    #[test]
    fn a_route_without_a_body_reads_none_whatever_is_sent() {
        let description = RouteDescription::new(Method::POST, "/items");
        assert!(read(&description, &request("/items", Some("text/plain"), "5")).is_ok());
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

    #[cfg(feature = "multipart")]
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
    fn refuses_a_form_body_sent_under_another_media_type_or_in_another_charset() {
        let description = with_form([Field::new("name", Schema::string())]);

        for content_type in [
            None,
            Some("application/json"),
            Some("text/plain"),
            Some("multipart/mixed; boundary=XyZ"),
            #[cfg(not(feature = "multipart"))]
            Some("multipart/form-data; boundary=XyZ"),
            Some("application/x-www-form-urlencoded; charset=latin1"),
        ] {
            assert_eq!(
                malformed(&description, &request("/login", content_type, "name=a")),
                Some(InputError::UnsupportedMediaType(Expected::Form)),
                "{content_type:?}"
            );
        }
        let utf8 = request(
            "/login",
            Some("application/x-www-form-urlencoded; charset=UTF-8"),
            "name=a",
        );
        assert_eq!(malformed(&description, &utf8), None);
    }

    #[test]
    fn an_empty_form_body_is_an_empty_form_whatever_its_media_type() {
        let description = with_form([Field::new("name", Schema::string())]);

        for content_type in [None, Some("text/plain"), FORM, Some("multipart/form-data")] {
            assert_eq!(
                extract(&description, &request("/login", content_type, "")).err(),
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
    fn refuses_an_urlencoded_form_with_a_bad_escape_or_bad_utf8() {
        let description = with_form([Field::new("name", Schema::string())]);
        let mut raw_latin1 = request("/login", FORM, "");
        *raw_latin1.body_mut() = Bytes::from_static(b"name=caf\xe9");

        assert_eq!(
            malformed(&description, &request("/login", FORM, "name=%zz")),
            Some(InputError::InvalidEscape(TextPart::Form))
        );
        assert_eq!(
            malformed(&description, &request("/login", FORM, "name=%FF")),
            Some(InputError::InvalidUtf8(TextPart::Form))
        );
        assert_eq!(
            malformed(&description, &raw_latin1),
            Some(InputError::InvalidUtf8(TextPart::Form))
        );
        assert_eq!(
            extract(&description, &request("/login", FORM, "name=caf%C3%A9"))
                .unwrap()
                .body(),
            Some(&json!({"name": "café"}))
        );
    }

    #[test]
    fn reads_an_urlencoded_form_sent_as_raw_utf8() {
        let description = with_form([Field::new("name", Schema::string())]);

        assert_eq!(
            extract(&description, &request("/login", FORM, "name=žė"))
                .unwrap()
                .body(),
            Some(&json!({"name": "žė"}))
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn refuses_a_multipart_text_field_that_is_not_utf8() {
        let description = with_form([Field::new("name", Schema::string())]);

        assert_eq!(
            malformed(&description, &multipart(&[(r#"name="name""#, b"caf\xe9")])),
            Some(InputError::InvalidUtf8(TextPart::Form))
        );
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
        #[cfg(feature = "multipart")]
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
        #[cfg(feature = "multipart")]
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

    // each part is its Content-Disposition parameters and its content
    #[cfg(feature = "multipart")]
    fn multipart(parts: &[(&str, &[u8])]) -> Request {
        multipart_with("multipart/form-data; boundary=XyZ", parts)
    }

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
    fn with_upload() -> RouteDescription {
        with_form([
            Field::new("title", Schema::string()),
            Field::new("file", Schema::file()),
            Field::new("extra", Schema::array(Schema::file())).with_default(json!([])),
        ])
    }

    #[cfg(feature = "multipart")]
    fn marker(filename: &str, index: usize) -> Value {
        json!({"filename": filename, "content_type": null, "size": 1, "index": index})
    }

    #[cfg(feature = "multipart")]
    #[tokio::test]
    async fn reads_a_large_form_already_in_memory_away_from_the_other_requests() {
        let directory = crate::upload::temp_file::tests::TestDirectory::new();
        let mut uploads = Uploads::default();
        uploads.set_directory(directory.path().to_owned());
        let large = vec![b'f'; LARGE_BODY];
        let request = multipart(&[
            (r#"name="title""#, b"t"),
            (r#"name="file"; filename="a.bin""#, &large),
        ]);
        let limits = InputLimits::default().with_file_memory_limit(0);

        let read = read_body(
            &inputs(&with_upload()),
            &request,
            &limits,
            Some(&uploads),
            None,
        )
        .await
        .unwrap()
        .ok()
        .unwrap();

        assert_eq!(read.files.len(), 1);
        assert_eq!(read.files[0].in_memory(), None);
        assert_eq!(read.files[0].bytes().await.unwrap(), large);
    }

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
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
        assert_eq!(file(&body["file"]).in_memory().unwrap().as_ref(), b"hello");
        let extra: Vec<String> = body["extra"]
            .as_array()
            .unwrap()
            .iter()
            .map(|marker| file(marker).filename().to_owned())
            .collect();
        assert_eq!(extra, ["b.txt", "c.txt"]);
    }

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
    #[test]
    fn a_malformed_multipart_body_fails_before_validation() {
        let inputs = inputs(&with_upload());
        let read = |request: &Request| {
            invalid(
                read_now(&inputs, request, &InputLimits::default())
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
    fn reports_where_invalid_json_stops_parsing() {
        let description =
            with_body(Schema::integer()).parameter(Parameter::query("limit", Schema::integer()));

        let errors = extract(&description, &json_request("/items", "{\n  \"a\": }"));

        assert_eq!(errors.err(), Some(json_invalid_at(9, "expected value")));
    }

    #[test]
    fn reports_a_body_cut_short_at_its_end_like_python() {
        let description = with_body(Schema::integer());

        let cut = extract(
            &description,
            &json_request("/items", r#"{"name": "anvil","#),
        );
        let blank = extract(&description, &json_request("/items", "   "));

        assert_eq!(
            cut.err(),
            Some(json_invalid_at(17, "EOF while parsing a value"))
        );
        assert_eq!(
            blank.err(),
            Some(json_invalid_at(3, "EOF while parsing a value"))
        );
    }

    // serde_json's `arbitrary_precision` reads such a number, so this holds whatever its features
    #[test]
    fn refuses_a_number_past_the_range_of_f64_as_invalid_json() {
        let description = with_body(Schema::any());
        let digits = format!("[{}]", "9".repeat(400));
        for (body, position) in [
            ("[1, 1e400]", 8),
            ("{\"a\": {\"b\": [true, -1e999]}}", 24),
            (digits.as_str(), 400),
        ] {
            let errors = extract(&description, &owned_json_request(body.to_owned()));

            assert_eq!(
                errors.err(),
                Some(json_invalid_at(position, "number out of range")),
                "{body}"
            );
        }
    }

    #[test]
    fn refuses_a_repeated_key_in_a_json_body_where_it_repeats() {
        let description = with_body(Schema::map(Schema::integer()))
            .parameter(Parameter::query("limit", Schema::integer()));

        let errors = extract(
            &description,
            &json_request("/items?limit=x", "{\"a\": 1,\n \"a\": 2}"),
        );

        assert_eq!(errors.err(), Some(json_invalid_at(12, "duplicate key `a`")));
    }

    fn owned_json_request(body: String) -> Request {
        let mut request = json_request("/items", "");
        *request.body_mut() = Bytes::from(body);
        request
    }

    fn locations(errors: &[ValidationError]) -> Vec<Value> {
        errors
            .iter()
            .map(|error| error.to_json()["loc"].take())
            .collect()
    }

    #[test]
    fn a_long_key_under_many_errors_is_cut_to_the_location_size_limit_in_each() {
        let description = with_body(Schema::map(Schema::array(Schema::integer())));
        let key = "k".repeat(5000);
        let body = json!({ key.as_str(): ["a", "b", "c"] }).to_string();
        let limits = InputLimits::default().with_error_location_size_limit(100);

        let errors = extract_within(
            &description,
            &PathParameters::default(),
            &owned_json_request(body),
            limits,
        )
        .unwrap_err();

        // `["body","",0]` takes 13 bytes, leaving the key 87
        let cut = "k".repeat(87);
        assert_eq!(
            locations(&errors),
            [
                json!(["body", cut, 0]),
                json!(["body", cut, 1]),
                json!(["body", cut, 2])
            ]
        );
        assert!(
            locations(&errors)
                .iter()
                .all(|location| location.to_string().len() == 100)
        );
    }

    #[test]
    fn an_unknown_query_name_is_cut_to_the_location_size_limit() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("q", Schema::string()))
            .forbid_unknown_query_parameters();
        let limits = InputLimits::default().with_error_location_size_limit(16);

        let errors = extract_within(
            &description,
            &PathParameters::default(),
            &request("/items?q=a&abcdefghijk=1", None, ""),
            limits,
        )
        .unwrap_err();

        assert_eq!(locations(&errors), [json!(["query", "abcd"])]);
    }

    #[test]
    fn the_repeated_key_a_json_error_names_is_cut_to_the_location_size_limit() {
        let description = with_body(Schema::map(Schema::integer()));
        let key = "k".repeat(50);
        let body = format!(r#"{{"{key}": 1, "{key}": 2}}"#);
        let within = |bytes| {
            let limits = InputLimits::default().with_error_location_size_limit(bytes);
            let errors = extract_within(
                &description,
                &PathParameters::default(),
                &owned_json_request(body.clone()),
                limits,
            )
            .unwrap_err();
            errors[0].to_json()["ctx"]["error"].take()
        };

        assert_eq!(within(50), json!(format!("duplicate key `{key}`")));
        assert_eq!(within(49), json!(format!("duplicate key `{}`", &key[..49])));
    }

    #[test]
    fn refuses_a_repeated_key_the_decoder_would_take() {
        let description = RouteDescription::new(Method::POST, "/items")
            .body_with_decoder(Schema::map(Schema::integer()), Anything);

        let errors = extract(&description, &json_request("/items", r#"{"a": 1, "a": 2}"#));

        assert_eq!(errors.err(), Some(json_invalid_at(11, "duplicate key `a`")));
    }

    #[test]
    fn an_integer_parameter_is_read_from_its_text_and_echoed_as_sent() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("limit", Schema::integer().greater_than(0)))
            .parameter(Parameter::query("page", Schema::integer()));
        let refused = |input: Value| {
            vec![
                ValidationError::at(ErrorKind::GreaterThan, json!(["query", "limit"]), input)
                    .with_context(json!({"gt": 0})),
            ]
        };

        let read = |uri| extract(&description, &request(uri, None, "")).err();
        let repeated = |input: Value| {
            vec![ValidationError::at(
                ErrorKind::MultipleValues,
                json!(["query", "page"]),
                input,
            )]
        };

        assert_eq!(read("/items?limit=5&page=3"), None);
        assert_eq!(read("/items?limit=0&page=3"), Some(refused(json!("0"))));
        assert_eq!(read("/items?limit=-7&page=3"), Some(refused(json!("-7"))));
        assert_eq!(
            read("/items?limit=1&page=1&page=2"),
            Some(repeated(json!(["1", "2"])))
        );
        assert_eq!(
            read("/items?limit=1&page=1&page=x"),
            Some(repeated(json!(["1", "x"])))
        );
    }

    #[test]
    fn a_refused_integer_parameter_counts_once_toward_the_error_limit() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("a", Schema::integer().greater_than(0)))
            .parameter(Parameter::query("ids", Schema::array(Schema::integer())));
        let limits = InputLimits::default().with_error_limit(3);

        let errors = extract_within(
            &description,
            &PathParameters::default(),
            &request("/items?a=0&ids=x&ids=y&ids=z", None, ""),
            limits,
        );

        assert_eq!(errors.err().map(|errors| errors.len()), Some(3));
    }

    #[test]
    fn an_integer_parameter_echoes_its_text_cut_to_the_error_input_size_limit() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::query("a", Schema::integer().greater_than(0)));
        let read = |uri, limit| {
            let limits = InputLimits::default().with_error_input_size_limit(limit);
            extract_within(
                &description,
                &PathParameters::default(),
                &request(uri, None, ""),
                limits,
            )
            .err()
        };
        let refused = |input: Value| {
            Some(vec![
                ValidationError::at(ErrorKind::GreaterThan, json!(["query", "a"]), input)
                    .with_context(json!({"gt": 0})),
            ])
        };

        assert_eq!(read("/items?a=-77", 5), refused(json!("-77")));
        assert_eq!(read("/items?a=-77", 4), refused(json!("-7")));
        assert_eq!(read("/items?a=-77", 2), refused(json!("")));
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
    fn refuses_a_query_with_a_bad_escape_or_bad_utf8_only_where_the_route_reads_it() {
        let with_query = inputs(
            &RouteDescription::new(Method::GET, "/items")
                .parameter(Parameter::query("tag", Schema::string())),
        );
        let with_key = inputs(&RouteDescription::new(Method::GET, "/items").security(
            SecuritySchemeDescription::api_key(ApiKeyLocation::Query, "key"),
        ));
        let without_query = inputs(&RouteDescription::new(Method::GET, "/items"));
        let limits = InputLimits::default();
        let bad_escape = request("/items?other=%zz", None, "");
        let bad_utf8 = request("/items?key=a&other=%C3", None, "");

        for inputs in [&with_query, &with_key] {
            assert_eq!(
                read_query(inputs, &bad_escape, &limits),
                Err(InputError::InvalidEscape(TextPart::Query))
            );
            assert_eq!(
                read_query(inputs, &bad_utf8, &limits),
                Err(InputError::InvalidUtf8(TextPart::Query))
            );
        }
        assert_eq!(
            read_query(&with_key, &request("/items?key=%41", None, ""), &limits),
            Ok(Vec::new())
        );
        assert_eq!(
            read_query(&without_query, &bad_escape, &limits),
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
    fn reads_a_cookie_value_as_sent_without_percent_decoding() {
        let description = RouteDescription::new(Method::GET, "/items")
            .parameter(Parameter::cookie("plain", Schema::string()))
            .parameter(Parameter::cookie("quoted", Schema::string()));
        let request = with_headers("/items", &[("cookie", b"plain=a%20b; quoted=\"c%2Fd\"")]);

        let arguments = extract(&description, &request).unwrap();

        assert_eq!(arguments.cookie("plain"), Some(&json!("a%20b")));
        assert_eq!(arguments.cookie("quoted"), Some(&json!("c%2Fd")));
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

        let errors = extract(&description, &json_request("/items?limit=x", "\"text\""));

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
            &json_request("/items?limit=x&zz=1", r#"{"nope": 1}"#),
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

        let refused = extract(&description, &json_request("/items?limit=x&zz=1", "true"));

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

        let refused_with_body = extract(&with_body, &json_request("/items?a=1", "true"));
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
