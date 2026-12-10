use std::sync::Arc;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use http::uri::{Parts, PathAndQuery, Scheme as UriScheme};
use http::{HeaderValue, Method, Uri};

use super::ServerError;
use super::panic::call_catching_panics;
use super::settings::DEFAULT_BODY_LIMIT;
use crate::background::take_background_tasks;
use crate::body::{Body, BodyError};
use crate::connection::{Connection, IN_PROCESS_CLIENT, IN_PROCESS_SERVER, RootPath, Scheme};
use crate::handler::{Request, RequestHandler, Response};
#[cfg(feature = "multipart")]
use crate::request_body::{BodyChunks, UnreadBody};
use crate::request_body::{BodyRefusal, ServerBodyLimit};
use crate::response::{allows_body, body_refused};

mod streamed;
#[cfg(feature = "websocket")]
mod websocket;

use streamed::Streamed;
#[cfg(feature = "websocket")]
pub use websocket::{InProcessWebSocket, WebSocketHandshake};

// how much of a body read as it arrives each piece holds
#[cfg(feature = "multipart")]
const CHUNK_SIZE: usize = 8 * 1024;

/// Answers requests as the [`Server`](crate::Server) does, without a socket, so tests can call a handler directly.
///
/// Like FastAPI's `TestClient`, a panic in the handler reaches the test by default.
#[derive(Debug)]
pub struct InProcessServer<Handler> {
    handler: Arc<Handler>,
    body_limit: usize,
    panics: Panics,
    root_path: Option<RootPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panics {
    // the test fails with the handler's own message, as FastAPI's raise_server_exceptions does
    Reach,
    Answer500,
}

impl<Handler: RequestHandler> InProcessServer<Handler> {
    /// Runs the handler's startup, then answers requests.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Startup`] when the handler fails to start.
    pub async fn start(handler: Handler) -> Result<Self, ServerError> {
        handler.startup().await.map_err(ServerError::Startup)?;
        Ok(Self {
            handler: Arc::new(handler),
            body_limit: DEFAULT_BODY_LIMIT,
            panics: Panics::Reach,
            root_path: None,
        })
    }

    /// The largest request body in bytes for a request whose handler sets no other limit, as [`Server::with_body_limit`](crate::Server::with_body_limit) sets it.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = bytes;
        self
    }

    /// Tells the app it is served under `path`, as [`Server::with_root_path`](crate::Server::with_root_path) does.
    #[must_use]
    pub fn with_root_path(mut self, path: impl AsRef<str>) -> Self {
        self.root_path = RootPath::new(path.as_ref());
        self
    }

    /// Answers a panic in the handler with a 500, as the server does, instead of letting it reach the test.
    #[must_use]
    pub fn catch_panics(mut self) -> Self {
        self.panics = Panics::Answer500;
        self
    }

    /// Answers `request`, reading the whole body and running the background tasks.
    ///
    /// A request whose URI is absolute, such as `https://example.com/items`, is answered as if it
    /// came over that scheme, `https` and `wss` being secure: the app sees the path and query,
    /// and the authority as the `Host` header unless the request has one.
    ///
    /// # Errors
    ///
    /// Returns the error a streamed body failed with, in place of the response.
    pub async fn send(&self, request: Request) -> Result<http::Response<Bytes>, BodyError> {
        let (parts, body) = self.send_streaming(request).await.into_parts();
        Ok(http::Response::from_parts(parts, body.into_bytes().await?))
    }

    /// Answers `request`, leaving the body to be read chunk by chunk; the background tasks run once it ends.
    ///
    /// An absolute URI is read as by [`send`](Self::send).
    pub async fn send_streaming(&self, request: Request) -> Response {
        let head = request.method() == Method::HEAD;
        let mut response = self.call(request).await;
        frame_like_hyper(&mut response, head);
        let tasks = take_background_tasks(&mut response);
        let panics = self.panics;
        response.map(|body| Body::from_stream(Streamed::new(body, tasks, panics)))
    }

    /// Runs the handler's shutdown.
    pub async fn stop(self) {
        self.handler.shutdown().await;
    }

    async fn call(&self, mut request: Request) -> Response {
        let mut connection = Connection::new(IN_PROCESS_CLIENT, IN_PROCESS_SERVER);
        connection.scheme = into_origin_form(&mut request);
        connection.add_to(&mut request);
        if let Some(root_path) = &self.root_path {
            root_path.add_to(&mut request);
        }
        let (mut head, body) = request.into_parts();
        head.extensions.insert(ServerBodyLimit(self.body_limit));
        let reading = self.handler.body_reading(&head);
        if body.len() > reading.limit().unwrap_or(self.body_limit) {
            return body_refused(BodyRefusal::TooLarge);
        }
        // handed out in small pieces, as a body arrives from a socket
        #[cfg(feature = "multipart")]
        let (head, body) = if reading.is_streamed() && !body.is_empty() {
            let mut head = head;
            UnreadBody::add_to(
                BodyChunks::from_bytes(body, CHUNK_SIZE),
                &mut head.extensions,
            );
            (head, Bytes::new())
        } else {
            (head, body)
        };
        let request = Request::from_parts(head, body);
        match self.panics {
            Panics::Reach => self.handler.call(request).await,
            Panics::Answer500 => call_catching_panics(&self.handler, request).await,
        }
    }
}

// a client sends a proxy the absolute form, which the proxy passes on as a path, a Host header and the connection's scheme
fn into_origin_form(request: &mut Request) -> Scheme {
    if request.uri().authority().is_none() {
        return Scheme::Http;
    }
    let Parts {
        scheme,
        authority,
        path_and_query,
        ..
    } = Parts::from(std::mem::take(request.uri_mut()));
    if let Some(authority) = authority
        && !request.headers().contains_key(HOST)
        && let Ok(host) = HeaderValue::from_str(authority.as_str())
    {
        request.headers_mut().insert(HOST, host);
    }
    *request.uri_mut() = Uri::from(path_and_query.unwrap_or(PathAndQuery::from_static("/")));
    match scheme.as_ref().map(UriScheme::as_str) {
        Some("https" | "wss") => Scheme::Https,
        _ => Scheme::Http,
    }
}

// what hyper adds to or removes from a response on the wire, other than the date
fn frame_like_hyper(response: &mut Response, head: bool) {
    let status = response.status();
    let bodiless = !allows_body(status);
    // hyper keeps a transfer encoding only on a response it sends a body with
    if head || bodiless {
        response.headers_mut().remove(TRANSFER_ENCODING);
    }
    let framed = [CONTENT_LENGTH, TRANSFER_ENCODING]
        .iter()
        .any(|header| response.headers().contains_key(header));
    if bodiless {
        response.headers_mut().remove(CONTENT_LENGTH);
    } else if !framed {
        match response.body().as_bytes() {
            Some(body) => {
                let length = HeaderValue::from(body.len());
                response.headers_mut().insert(CONTENT_LENGTH, length);
            }
            // nor does hyper frame a stream it will not send
            None if head => {}
            None => {
                let chunked = HeaderValue::from_static("chunked");
                response.headers_mut().insert(TRANSFER_ENCODING, chunked);
            }
        }
    }
    if head || bodiless {
        *response.body_mut() = Body::empty();
    }
}
