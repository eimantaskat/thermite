use std::fmt;
use std::sync::{Arc, OnceLock};

use http::StatusCode;
use serde_json::Value;

use super::ValidationError;
use crate::handler::Response;
use crate::response::{attach_error, json_response};

/// Why a request did not match its route, answered as a 422.
#[derive(Debug, Clone)]
pub struct RequestValidationError {
    errors: Vec<ValidationError>,
    // built only when an exception handler asks, since the 422 body is written without them
    values: OnceLock<Vec<Value>>,
}

impl RequestValidationError {
    pub(super) fn new(errors: Vec<ValidationError>) -> Self {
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
