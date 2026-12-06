use std::borrow::Cow;
use std::mem;

use bytes::Bytes;
use serde_json::{Map, Value};

use super::{Content, named_values};
use crate::parse::{Expected, InputError, InputLimits, PairsError, TextPart, parse_query};
#[cfg(feature = "multipart")]
use crate::parse::{PartValue, parse_multipart};
use crate::schema::{Field, Schema, UnknownFields};
#[cfg(feature = "multipart")]
use crate::upload::UploadedFile;
use crate::upload::without_index;

// the declared fields as an object, and the files their markers stand for
pub(super) struct FormInput {
    pub(super) value: Value,
    #[cfg(feature = "multipart")]
    pub(super) files: Vec<UploadedFile>,
}

impl FormInput {
    fn text(value: Value) -> Self {
        Self {
            value,
            #[cfg(feature = "multipart")]
            files: Vec::new(),
        }
    }
}

// a value of a multipart field: text, or a file standing in the form as its marker
#[cfg(feature = "multipart")]
enum FormValue {
    Text(String),
    File { marker: Value, has_filename: bool },
}

#[cfg(feature = "multipart")]
impl FormValue {
    fn to_value(&self) -> Value {
        match self {
            Self::Text(text) => Value::from(text.as_str()),
            Self::File { marker, .. } => marker.clone(),
        }
    }

    // like FastAPI, an empty value is missing, and so is a file without a filename to a field of files
    fn is_sent(&self, takes_files: bool) -> bool {
        match self {
            Self::Text(text) => !text.is_empty(),
            Self::File { has_filename, .. } => *has_filename || !takes_files,
        }
    }

    // a list keeps its empty text, but drops what a browser sends for a file input left empty
    fn is_kept_in_list(&self, takes_files: bool) -> bool {
        match self {
            Self::Text(_) => true,
            Self::File { has_filename, .. } => *has_filename || !takes_files,
        }
    }
}

pub(super) fn form_input(
    schema: &Schema,
    body: &Bytes,
    content: &Content,
    limits: &InputLimits,
) -> Result<FormInput, InputError> {
    let fields = schema.fields().unwrap_or_default();
    let unknown_fields = schema.on_unknown_fields();
    // an empty body is no body, whatever its content type says
    if body.is_empty() {
        return Ok(FormInput::text(Value::Object(Map::new())));
    }
    match content {
        Content::Form => {
            let text =
                std::str::from_utf8(body).map_err(|_| InputError::InvalidUtf8(TextPart::Form))?;
            let limit = limits.form_field_limit();
            let pairs = parse_query(text, limit).map_err(|error| match error {
                PairsError::TooMany => InputError::TooManyFields(limit),
                PairsError::Encoding(error) => InputError::encoding(error, TextPart::Form),
            })?;
            // the same limit as a multipart text field, counted in UTF-8 bytes once decoded
            if pairs
                .iter()
                .any(|(_, value)| value.len() > limits.field_size_limit())
            {
                return Err(InputError::FieldTooLarge(limits.field_size_limit()));
            }
            // like FastAPI, an empty value is missing, though a list keeps its empty items
            let text_reading = Reading {
                to_value: |value: &Cow<'_, str>| Value::from(value.as_ref()),
                is_sent: |value: &Cow<'_, str>, _| !value.is_empty(),
                is_kept: |_: &Cow<'_, str>, _| true,
            };
            Ok(FormInput::text(object(
                fields,
                unknown_fields,
                &pairs,
                &text_reading,
            )))
        }
        #[cfg(feature = "multipart")]
        Content::Multipart { boundary } => {
            let boundary = boundary.as_deref().ok_or(InputError::MissingBoundary)?;
            let mut files = Vec::new();
            let pairs: Vec<(Cow<'_, str>, FormValue)> = parse_multipart(body, boundary, limits)?
                .into_iter()
                .map(|(name, value)| {
                    let value = match value {
                        PartValue::Text(text) => FormValue::Text(text),
                        PartValue::File(file) => {
                            let value = FormValue::File {
                                marker: file.marker(files.len()),
                                has_filename: !file.filename().is_empty(),
                            };
                            files.push(file);
                            value
                        }
                    };
                    (Cow::Owned(name), value)
                })
                .collect();
            let part_reading = Reading {
                to_value: FormValue::to_value,
                is_sent: FormValue::is_sent,
                is_kept: FormValue::is_kept_in_list,
            };
            Ok(FormInput {
                value: object(fields, unknown_fields, &pairs, &part_reading),
                files,
            })
        }
        Content::Json | Content::Other => Err(InputError::UnsupportedMediaType(Expected::Form)),
    }
}

// the values of a single field sent more than once are refused as they were sent, so their files' markers lose the index only the core reads
fn repeats_without_index(field: &Field, value: Value) -> Value {
    match value {
        Value::Array(values) if !field.schema().is_array() => {
            Value::Array(values.into_iter().map(without_index).collect())
        }
        value => value,
    }
}

// how one kind of form value reads: as JSON, whether it counts as sent alone, and whether a list keeps it, given whether the field takes files
struct Reading<ToValue, IsSent, IsKept> {
    to_value: ToValue,
    is_sent: IsSent,
    is_kept: IsKept,
}

fn object<V>(
    fields: &[Field],
    unknown_fields: UnknownFields,
    pairs: &[(Cow<'_, str>, V)],
    reading: &Reading<impl Fn(&V) -> Value, impl Fn(&V, bool) -> bool, impl Fn(&V, bool) -> bool>,
) -> Value {
    let members = fields.iter().filter_map(|field| {
        let takes_files = field.schema().takes_files();
        named_values(
            pairs,
            field,
            &reading.to_value,
            &reading.to_value,
            |value| (reading.is_sent)(value, takes_files),
            |value| (reading.is_kept)(value, takes_files),
        )
        .map(|value| (field.name().to_owned(), repeats_without_index(field, value)))
    });
    let mut object: Map<String, Value> = members.collect();
    if unknown_fields.forbids() {
        // kept for validation to refuse, as FastAPI reports them: one value as sent, even empty, a repeated one as a list
        let undeclared = pairs
            .iter()
            .filter(|(name, _)| !fields.iter().any(|field| field.name() == name.as_ref()));
        for (name, value) in undeclared {
            let value = without_index((reading.to_value)(value));
            match object.get_mut(name.as_ref()) {
                Some(Value::Array(values)) => values.push(value),
                Some(first) => *first = Value::Array(vec![mem::take(first), value]),
                None => {
                    object.insert(name.clone().into_owned(), value);
                }
            }
        }
    }
    Value::Object(object)
}
