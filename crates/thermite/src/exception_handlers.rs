//! The exception handlers an app answers with by default, like `fastapi.exception_handlers`.
//!
//! An exception handler of the app's own can do something first, such as log the error, then
//! answer as the default would.
//!
//! ```
//! use thermite::{App, HttpError, RequestInfo, Response, exception_handlers};
//!
//! fn log_and_answer(request: &RequestInfo, error: &HttpError) -> Response {
//!     tracing::warn!(path = request.uri().path(), %error, "request failed");
//!     exception_handlers::http_error(request, error)
//! }
//!
//! let app = App::new().exception_handler(log_and_answer);
//! ```

use thermite_core::{HttpError, RequestValidationError, Response};

use crate::request_info::RequestInfo;

/// Answers an [`HttpError`] as the app does by default: `{"detail": ...}` with its status and headers.
#[must_use]
pub fn http_error(_request: &RequestInfo, error: &HttpError) -> Response {
    error.clone().into_response()
}

/// Answers a [`RequestValidationError`] as the app does by default: a 422 with `{"detail": [...]}`.
#[must_use]
pub fn request_validation_error(
    _request: &RequestInfo,
    error: &RequestValidationError,
) -> Response {
    error.clone().into_response()
}
