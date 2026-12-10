use std::fmt::Write;

use bytes::Bytes;
use http::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HOST, LOCATION, TRANSFER_ENCODING,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use serde::Serialize;
use thermite_core::{BodyError, Request, Response};

use super::TestClient;
use super::test_multipart::TestMultipart;
use super::test_response::{TestResponse, TestStreamingResponse};
use super::test_url::{InvalidBaseUrl, TestUrl};

/// Why a test request could not be sent, or its response not read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TestRequestError {
    /// A path that does not start with `/` and is not an absolute `http` or `https` URL.
    #[error("the path `{path}` must start with `/` or be an absolute http or https URL")]
    MissingLeadingSlash {
        /// The path as given.
        path: String,
    },
    /// The client's [base URL](crate::TestClient::with_base_url) is invalid.
    #[error(transparent)]
    BaseUrl(#[from] InvalidBaseUrl),
    /// A header name or value, or the path, that is not valid HTTP.
    #[error("the request is not valid HTTP")]
    Http(#[from] http::Error),
    /// A body given to [`TestRequest::json`] that does not serialize.
    #[error("the body could not be written as JSON")]
    Body(#[from] serde_json::Error),
    /// The app's streamed body failed while it was read.
    #[error("the response body failed while it was streamed")]
    ResponseBody(#[from] BodyError),
    /// The app redirected more times in a row than the client [follows](crate::TestClient::with_max_redirects), as httpx's `TooManyRedirects`.
    #[error("the app redirected more than {max} times, the last time to `{location}`")]
    TooManyRedirects {
        /// Where the last redirect pointed.
        location: String,
        /// The most redirects the client follows in a row.
        max: usize,
    },
}

/// A request being built by a [`TestClient`](crate::TestClient), sent with [`send`](Self::send).
///
/// A mistake, such as an invalid header, is kept until `send`, so the calls can still be chained.
#[derive(Debug)]
pub struct TestRequest<'client> {
    client: &'client TestClient,
    method: Method,
    target: String,
    headers: Result<HeaderMap, http::Error>,
    body: Result<Bytes, serde_json::Error>,
    // added at send, so that a content type the test sets is the only one
    body_type: Option<HeaderValue>,
    follow_redirects: bool,
}

// the last response, the URL it answered and the redirects before it
struct Answered {
    response: Response,
    url: Uri,
    history: Vec<TestResponse>,
}

// a request ready to go out, kept so a redirect can be sent from it
struct Prepared {
    method: Method,
    url: TestUrl,
    headers: HeaderMap,
    body: Bytes,
}

impl<'client> TestRequest<'client> {
    pub(super) fn new(client: &'client TestClient, method: Method, target: String) -> Self {
        Self {
            client,
            method,
            target,
            headers: Ok(HeaderMap::new()),
            body: Ok(Bytes::new()),
            body_type: None,
            follow_redirects: client.redirects.follow,
        }
    }

    /// Adds a header.
    ///
    /// A `Cookie` header sends only its own cookies, in place of the client's for this request.
    #[must_use]
    pub fn header<Name, Value>(mut self, name: Name, value: Value) -> Self
    where
        HeaderName: TryFrom<Name>,
        <HeaderName as TryFrom<Name>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<Value>,
        <HeaderValue as TryFrom<Value>>::Error: Into<http::Error>,
    {
        self.headers = self.headers.and_then(|mut headers| {
            let name = HeaderName::try_from(name).map_err(Into::into)?;
            let value = HeaderValue::try_from(value).map_err(Into::into)?;
            headers.append(name, value);
            Ok(headers)
        });
        self
    }

    /// Sends `body` as it is, with no `Content-Type` unless one is set as a header; a route reading a body answers a body without one with 415.
    #[must_use]
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = Ok(body.into());
        self.body_type = None;
        self
    }

    /// Sends `body` as JSON, with `Content-Type: application/json` unless another one is set.
    #[must_use]
    pub fn json(mut self, body: &impl Serialize) -> Self {
        self.body = serde_json::to_vec(body).map(Bytes::from);
        self.body_type = Some(HeaderValue::from_static("application/json"));
        self
    }

    /// Sends `pairs` as an urlencoded form, like httpx's `data`.
    ///
    /// They are encoded as a browser does: every byte but letters, digits and `*-._` escaped, and spaces as `+`.
    #[must_use]
    pub fn form<Name: AsRef<str>, Value: AsRef<str>>(
        mut self,
        pairs: impl IntoIterator<Item = (Name, Value)>,
    ) -> Self {
        let mut encoded = String::new();
        for (name, value) in pairs {
            if !encoded.is_empty() {
                encoded.push('&');
            }
            form_encode(&mut encoded, name.as_ref());
            encoded.push('=');
            form_encode(&mut encoded, value.as_ref());
        }
        self.body = Ok(Bytes::from(encoded));
        self.body_type = Some(HeaderValue::from_static(
            "application/x-www-form-urlencoded",
        ));
        self
    }

    /// Sends `form` as a multipart form, like httpx's `data` and `files`.
    #[must_use]
    pub fn multipart(mut self, form: &TestMultipart) -> Self {
        let (content_type, body) = form.encode();
        self.body = Ok(body);
        self.body_type = Some(content_type);
        self
    }

    /// Whether a redirect is followed, in place of the client's [setting](crate::TestClient::follow_redirects), which follows them unless told not to, like httpx's `follow_redirects`.
    ///
    /// Followed, a `301`, `302`, `303`, `307` or `308` with a `Location` is answered by a request
    /// there, as httpx sends it: a `303`, a `302`, or a `301` to a `POST`, turns into a `GET` without
    /// the body; `Authorization` is dropped on the way to another host, and the cookies the app
    /// set on the way go along.
    #[must_use]
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// Sends the request, reading the whole response and running its background tasks.
    ///
    /// # Errors
    ///
    /// Returns a [`TestRequestError`] when the request is invalid, the app redirects more times
    /// in a row than the client [follows](crate::TestClient::with_max_redirects), or the app's
    /// streamed body fails.
    pub async fn send(self) -> Result<TestResponse, TestRequestError> {
        let Answered {
            response,
            url,
            history,
        } = self.respond().await?;
        let (head, body) = response.into_parts();
        Ok(TestResponse::new(head, body.into_bytes().await?, url).with_history(history))
    }

    /// Sends the request, answering once the response's head is ready, its body left to be read chunk by chunk.
    ///
    /// A redirect is followed as by [`send`](Self::send).
    ///
    /// # Errors
    ///
    /// Returns a [`TestRequestError`] when the request is invalid, the app redirects more times
    /// in a row than the client [follows](crate::TestClient::with_max_redirects), or the
    /// streamed body of a redirect fails.
    pub async fn stream(self) -> Result<TestStreamingResponse, TestRequestError> {
        let Answered {
            response,
            url,
            history,
        } = self.respond().await?;
        Ok(TestStreamingResponse::new(response, url, history))
    }

    async fn respond(self) -> Result<Answered, TestRequestError> {
        let client = self.client;
        let follow = self.follow_redirects;
        let mut prepared = self.prepare()?;
        let mut history = Vec::new();
        loop {
            let request = prepared.to_request(client)?;
            let url = request.uri().clone();
            let response = client.server.send_streaming(request).await;
            client.store_cookies(&prepared.url, response.headers());
            let Some(next) = follow.then(|| prepared.redirected(&response)).flatten() else {
                return Ok(Answered {
                    response,
                    url,
                    history,
                });
            };
            // read through, so its background tasks run before the next request or the error
            let (head, body) = response.into_parts();
            let redirect = TestResponse::new(head, body.into_bytes().await?, url);
            if history.len() == client.redirects.max {
                return Err(TestRequestError::TooManyRedirects {
                    location: next.url.to_uri_string(),
                    max: client.redirects.max,
                });
            }
            history.push(redirect);
            prepared = next;
        }
    }

    // the request with the client's cookies, and the URL they were sent to
    #[cfg(feature = "websocket")]
    pub(super) fn build(self) -> Result<(Request, TestUrl), TestRequestError> {
        let client = self.client;
        let prepared = self.prepare()?;
        let request = prepared.to_request(client)?;
        Ok((request, prepared.url))
    }

    #[cfg(feature = "websocket")]
    pub(super) fn client(&self) -> &'client TestClient {
        self.client
    }

    fn prepare(self) -> Result<Prepared, TestRequestError> {
        let base_url = self.client.base_url.as_ref().map_err(Clone::clone)?;
        let Some(url) = base_url.join(&self.target) else {
            return Err(TestRequestError::MissingLeadingSlash { path: self.target });
        };
        let mut headers = self.headers?;
        let body = self.body?;
        // httpx declares an empty body only for the methods that usually carry one
        let declares_length =
            !body.is_empty() || [Method::POST, Method::PUT, Method::PATCH].contains(&self.method);
        // what httpx sends without being told, the host being the base URL's
        if !headers.contains_key(HOST) {
            let host = HeaderValue::try_from(url.authority.as_str()).map_err(http::Error::from)?;
            headers.insert(HOST, host);
        }
        if declares_length && !headers.contains_key(CONTENT_LENGTH) {
            headers.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
        }
        if let Some(body_type) = self.body_type
            && !headers.contains_key(CONTENT_TYPE)
        {
            headers.insert(CONTENT_TYPE, body_type);
        }
        Ok(Prepared {
            method: self.method,
            url,
            headers,
            body,
        })
    }
}

impl Prepared {
    fn to_request(&self, client: &TestClient) -> Result<Request, TestRequestError> {
        let mut request = http::Request::builder()
            .method(self.method.clone())
            .uri(self.url.to_uri_string())
            .body(self.body.clone())?;
        *request.headers_mut() = self.headers.clone();
        if !self.headers.contains_key(COOKIE)
            && let Some(cookies) = client.cookie_header(&self.url)
        {
            request.headers_mut().insert(
                COOKIE,
                HeaderValue::try_from(cookies).map_err(http::Error::from)?,
            );
        }
        Ok(request)
    }

    // the request httpx sends after `response`, or None when it isn't a redirect to follow
    fn redirected(&self, response: &Response) -> Option<Self> {
        let status = response.status();
        let redirects = [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ];
        if !redirects.contains(&status) {
            return None;
        }
        let location = response.headers().get(LOCATION)?.to_str().ok()?;
        let url = self.url.resolve(location)?;
        let becomes_get = match status {
            StatusCode::SEE_OTHER | StatusCode::FOUND => self.method != Method::HEAD,
            StatusCode::MOVED_PERMANENTLY => self.method == Method::POST,
            _ => false,
        };
        let method = if becomes_get {
            Method::GET
        } else {
            self.method.clone()
        };
        let mut headers = self.headers.clone();
        if !self.url.same_origin(&url) {
            if !self.url.is_upgraded_to(&url) {
                headers.remove(AUTHORIZATION);
            }
            headers.insert(HOST, HeaderValue::try_from(url.authority.as_str()).ok()?);
        }
        let body = if method != self.method && method == Method::GET {
            headers.remove(CONTENT_LENGTH);
            headers.remove(TRANSFER_ENCODING);
            Bytes::new()
        } else {
            self.body.clone()
        };
        // the jar's cookies for the new URL take the place of the ones sent
        headers.remove(COOKIE);
        Some(Self {
            method,
            url,
            headers,
            body,
        })
    }
}

fn form_encode(encoded: &mut String, text: &str) {
    for byte in text.bytes() {
        match byte {
            b' ' => encoded.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(char::from(byte));
            }
            // writing to a String cannot fail
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
}
