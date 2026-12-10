use std::fmt;
use std::sync::Arc;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::{Value, json};

use crate::description::ResponseDescription;
use crate::handler::Response;
use crate::response::{attach_error, json_response};
use crate::schema::{Field, Schema};

/// An error answered to the client, like FastAPI's `HTTPException`.
///
/// It answers `{"detail": ...}` with its status and headers.
///
/// ```
/// use thermite_core::HttpError;
/// use http::{HeaderValue, StatusCode, header};
///
/// let error = HttpError::new(StatusCode::NOT_FOUND, "Item not found")
///     .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
/// let response = error.into_response();
/// assert_eq!(response.status(), StatusCode::NOT_FOUND);
/// assert_eq!(
///     response.body().as_bytes().map(|bytes| &bytes[..]),
///     Some(&br#"{"detail":"Item not found"}"#[..]),
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    status: StatusCode,
    detail: Value,
    // boxed, since a HeaderMap alone would make the error too large to return cheaply
    headers: Box<HeaderMap>,
}

impl HttpError {
    /// An error with `status` whose body's `detail` is `detail`, text or any JSON value.
    #[must_use]
    pub fn new(status: StatusCode, detail: impl Into<Value>) -> Self {
        Self {
            status,
            detail: detail.into(),
            headers: Box::default(),
        }
    }

    /// Adds a header to the response, such as `WWW-Authenticate` on a 401.
    #[must_use]
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.append(name, value);
        self
    }

    /// The status answered.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The body's `detail`.
    #[must_use]
    pub fn detail(&self) -> &Value {
        &self.detail
    }

    /// The headers added to the response.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    // the body of one whose detail is text, such as the server's 413
    pub(crate) fn text_schema() -> Schema {
        Schema::object([Field::new("detail", Schema::string())])
    }

    /// How the docs list an error with `status` and a text detail: a `{"detail": string}` body under `description`.
    ///
    /// ```
    /// use http::StatusCode;
    /// use thermite_core::HttpError;
    ///
    /// let missing = HttpError::response_description(StatusCode::NOT_FOUND, "Item not found");
    /// assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    /// ```
    #[must_use]
    pub fn response_description(
        status: StatusCode,
        description: impl Into<String>,
    ) -> ResponseDescription {
        ResponseDescription::new(status, description).with_schema(Self::text_schema())
    }

    /// The response answering the error.
    ///
    /// The response carries the error too, so an exception handler can still read it.
    #[must_use]
    pub fn into_response(self) -> Response {
        let mut response = self.response();
        attach_error(&mut response, Arc::new(self));
        response
    }

    /// The response answering the error, carrying `error` in its place, so an exception handler finds `error`'s type rather than an `HttpError`.
    ///
    /// An error type of the app's own answers with it as an `HttpError` would, while an
    /// exception handler for that type can still replace the answer.
    ///
    /// ```
    /// use http::StatusCode;
    /// use thermite_core::{HttpError, response_error};
    ///
    /// #[derive(Debug, thiserror::Error)]
    /// #[error("Item not found")]
    /// struct ItemNotFound;
    ///
    /// let response = HttpError::new(StatusCode::NOT_FOUND, "Item not found")
    ///     .into_response_for(ItemNotFound);
    /// let error = response_error(&response).and_then(|error| error.downcast_ref::<ItemNotFound>());
    /// assert!(error.is_some());
    /// ```
    #[must_use]
    pub fn into_response_for(
        self,
        error: impl std::error::Error + Send + Sync + 'static,
    ) -> Response {
        let mut response = self.response();
        attach_error(&mut response, Arc::new(error));
        response
    }

    fn response(&self) -> Response {
        let mut response = json_response(self.status, json!({ "detail": self.detail }).to_string());
        response.headers_mut().extend(self.headers.as_ref().clone());
        response
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(detail) = self.detail.as_str() {
            write!(formatter, "{}: {detail}", self.status)
        } else {
            write!(formatter, "{}: {}", self.status, self.detail)
        }
    }
}

impl std::error::Error for HttpError {}

#[cfg(test)]
mod tests {
    use http::header::{ALLOW, CONTENT_TYPE};

    use super::*;
    use crate::response::response_error;

    #[test]
    fn answers_the_detail_with_its_status_and_headers() {
        let error = HttpError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
            .with_header(ALLOW, HeaderValue::from_static("GET"));

        let response = error.clone().into_response();

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(response.headers()[ALLOW], "GET");
        assert_eq!(
            response.body().as_bytes(),
            Some(&bytes::Bytes::from(r#"{"detail":"Method Not Allowed"}"#))
        );
        let attached = response_error(&response).and_then(|error| error.downcast_ref());
        assert_eq!(attached, Some(&error));
    }

    #[test]
    fn answers_as_itself_while_carrying_another_error() {
        let error = HttpError::new(StatusCode::CONFLICT, "Taken")
            .with_header(ALLOW, HeaderValue::from_static("GET"));
        let carried = HttpError::new(StatusCode::IM_A_TEAPOT, "carried");

        let response = error.into_response_for(carried.clone());

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[ALLOW], "GET");
        assert_eq!(
            response.body().as_bytes(),
            Some(&bytes::Bytes::from(r#"{"detail":"Taken"}"#))
        );
        let attached = response_error(&response).and_then(|error| error.downcast_ref());
        assert_eq!(attached, Some(&carried));
    }

    #[test]
    fn lists_a_text_detail_in_the_docs() {
        assert_eq!(
            HttpError::response_description(StatusCode::NOT_FOUND, "Missing"),
            ResponseDescription::new(StatusCode::NOT_FOUND, "Missing")
                .with_schema(HttpError::text_schema())
        );
    }

    // clippy's result_large_err warns from 128 bytes, in the code of every user returning one
    #[test]
    fn is_small_enough_to_return_in_a_result_without_a_lint() {
        assert!(
            size_of::<HttpError>() < 128,
            "{} bytes",
            size_of::<HttpError>()
        );
    }

    #[test]
    fn shows_the_status_and_the_detail() {
        let text = HttpError::new(StatusCode::NOT_FOUND, "Item not found");
        let structured = HttpError::new(StatusCode::CONFLICT, json!({"id": 3}));

        assert_eq!(text.to_string(), "404 Not Found: Item not found");
        assert_eq!(structured.to_string(), r#"409 Conflict: {"id":3}"#);
        assert_eq!(structured.detail(), &json!({"id": 3}));
        assert_eq!(structured.status(), StatusCode::CONFLICT);
        assert!(structured.headers().is_empty());
    }
}
