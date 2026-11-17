use std::str::Utf8Error;

use bytes::Bytes;
use http::response::Parts;
use http::{HeaderMap, StatusCode};
use serde::de::DeserializeOwned;
use thermite_core::{BodyError, Response};

/// A response to a test request, its body read whole.
#[derive(Debug)]
pub struct TestResponse {
    head: Parts,
    body: Bytes,
}

impl TestResponse {
    pub(super) fn new(head: Parts, body: Bytes) -> Self {
        Self { head, body }
    }

    /// The response's status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.head.status
    }

    /// The response's headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.head.headers
    }

    /// The response's body.
    #[must_use]
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// The body as text.
    ///
    /// # Errors
    ///
    /// Returns a [`Utf8Error`] when the body is not UTF-8.
    pub fn text(&self) -> Result<&str, Utf8Error> {
        str::from_utf8(self.body())
    }

    /// The body read as JSON into `T`, such as a [`Value`](crate::Value) or a model.
    ///
    /// # Errors
    ///
    /// Returns a [`serde_json::Error`] when the body is not JSON of `T`.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(self.body())
    }

    /// The response as an HTTP response.
    #[must_use]
    pub fn into_response(self) -> Response {
        Response::from_parts(self.head, self.body.into())
    }
}

/// A response to a test request whose body is read as it is produced, like httpx's `client.stream`, so an endless one can be tested.
///
/// The response's background tasks run once its body has ended.
#[derive(Debug)]
pub struct TestStreamingResponse {
    response: Response,
}

impl TestStreamingResponse {
    pub(super) fn new(response: Response) -> Self {
        Self { response }
    }

    /// The response's status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.response.status()
    }

    /// The response's headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    /// The next chunk as the app's stream produced it, or `None` once the body has ended.
    ///
    /// Over the wire, chunks may be split or joined.
    pub async fn chunk(&mut self) -> Option<Result<Bytes, BodyError>> {
        self.response.body_mut().chunk().await
    }

    /// The response as an HTTP response, its body still to be read.
    #[must_use]
    pub fn into_response(self) -> Response {
        self.response
    }
}
