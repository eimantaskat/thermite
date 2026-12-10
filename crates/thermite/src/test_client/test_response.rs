use std::str::Utf8Error;

use bytes::Bytes;
use http::response::Parts;
use http::{HeaderMap, StatusCode, Uri};
use serde::de::DeserializeOwned;
use thermite_core::{BodyError, Response};

/// A response to a test request, its body read whole.
#[derive(Debug)]
pub struct TestResponse {
    head: Parts,
    body: Bytes,
    url: Uri,
    history: Vec<TestResponse>,
}

impl TestResponse {
    pub(super) fn new(head: Parts, body: Bytes, url: Uri) -> Self {
        Self {
            head,
            body,
            url,
            history: Vec::new(),
        }
    }

    pub(super) fn with_history(mut self, history: Vec<TestResponse>) -> Self {
        self.history = history;
        self
    }

    /// The URL of the request this answers, such as `https://testserver/me`, the last one sent when redirects were followed.
    #[must_use]
    pub fn url(&self) -> &Uri {
        &self.url
    }

    /// The redirects followed on the way to this response, the first one first, each with its [`url`](Self::url); empty when there were none.
    ///
    /// A redirect's own history is empty, the redirects before it being the ones before it here.
    #[must_use]
    pub fn history(&self) -> &[TestResponse] {
        &self.history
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
    url: Uri,
    history: Vec<TestResponse>,
}

impl TestStreamingResponse {
    pub(super) fn new(response: Response, url: Uri, history: Vec<TestResponse>) -> Self {
        Self {
            response,
            url,
            history,
        }
    }

    /// The URL of the request this answers, the last one sent when redirects were followed.
    #[must_use]
    pub fn url(&self) -> &Uri {
        &self.url
    }

    /// The redirects followed on the way to this response, the first one first, each read whole; empty when there were none.
    #[must_use]
    pub fn history(&self) -> &[TestResponse] {
        &self.history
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
