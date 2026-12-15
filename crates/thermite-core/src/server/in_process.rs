use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use http::uri::{Parts, PathAndQuery, Scheme as UriScheme};
use http::{HeaderValue, Method, Uri};
use tracing::{Instrument, Span};

use super::panic::call_catching_panics;
#[cfg(feature = "multipart")]
use super::read_deadline;
use super::settings::{
    DEFAULT_BACKGROUND_TASK_TIMEOUT, DEFAULT_BODY_LIMIT, DEFAULT_BODY_READ_TIMEOUT,
    DEFAULT_REQUEST_TIMEOUT, SHORTEST_TIMEOUT, check_timeout,
};
use super::{RequestIds, ServerError, ServerSetting, timed_out};
use crate::background::take_background_tasks;
use crate::body::{Body, BodyError};
use crate::connection::{
    Connection, IN_PROCESS_CLIENT, IN_PROCESS_SERVER, Peer, RootPath, Scheme, TrustedProxies,
};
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
/// A panic in the handler reaches the test by default, so the test fails with its message.
///
/// Each request is answered as if it came on a connection of its own, and the response's
/// background tasks run before the body ends, so the server's background task limit never
/// makes a request wait here. The request timeout, the background task timeout and the body
/// read timeout hold as on the server: a body is all there at once, so the body read timeout
/// only marks when the request timeout starts for a form the router reads as it arrives and
/// nothing reads.
#[derive(Debug)]
pub struct InProcessServer<Handler> {
    handler: Arc<Handler>,
    body_limit: usize,
    // a whole body is all there at once, so only a body read as it arrives has a deadline
    #[cfg_attr(not(feature = "multipart"), allow(dead_code))]
    body_read_timeout: Option<Duration>,
    request_timeout: Option<Duration>,
    background_task_timeout: Option<Duration>,
    panics: Panics,
    root_path: Option<RootPath>,
    trusted_proxies: TrustedProxies,
    request_ids: Option<RequestIds>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panics {
    // the test fails with the handler's own message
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
            body_read_timeout: Some(DEFAULT_BODY_READ_TIMEOUT),
            request_timeout: Some(DEFAULT_REQUEST_TIMEOUT),
            background_task_timeout: Some(DEFAULT_BACKGROUND_TASK_TIMEOUT),
            panics: Panics::Reach,
            root_path: None,
            trusted_proxies: TrustedProxies::default(),
            request_ids: None,
        })
    }

    /// The largest request body in bytes for a request whose handler sets no other limit, as [`Server::with_body_limit`](crate::Server::with_body_limit) sets it.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = bytes;
        self
    }

    /// How long a client may take to send a request's body, 30 seconds by default, as [`Server::with_body_read_timeout`](crate::Server::with_body_read_timeout) sets it, for a request whose handler sets no other timeout.
    ///
    /// `None` turns it off.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_body_read_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.body_read_timeout = checked(ServerSetting::BodyReadTimeout, timeout.into())?;
        Ok(self)
    }

    /// How long the app may take to answer, until its response's head is ready, 60 seconds by default, as [`Server::with_request_timeout`](crate::Server::with_request_timeout) sets it.
    ///
    /// A slower answer is dropped and replaced by 503 `{"detail":"Service Unavailable"}`.
    /// `None` turns it off.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_request_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.request_timeout = checked(ServerSetting::RequestTimeout, timeout.into())?;
        Ok(self)
    }

    /// How long a response's background tasks may run in all, 5 minutes by default, as [`Server::with_background_task_timeout`](crate::Server::with_background_task_timeout) sets it.
    ///
    /// Past it the task running is dropped and those after it are skipped, with a warning.
    /// `None` turns it off.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_background_task_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.background_task_timeout =
            checked(ServerSetting::BackgroundTaskTimeout, timeout.into())?;
        Ok(self)
    }

    /// Tells the app it is served under `path`, as [`Server::with_root_path`](crate::Server::with_root_path) does.
    #[must_use]
    pub fn with_root_path(mut self, path: impl AsRef<str>) -> Self {
        self.root_path = RootPath::new(path.as_ref());
        self
    }

    /// Believes the forwarded headers of requests from `proxies`, as [`Server::with_trusted_proxies`](crate::Server::with_trusted_proxies) does; every request comes from `127.0.0.1:50000`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::IncomingRequestIdsUntrusted`] when request IDs trust incoming IDs
    /// and `proxies` name no peer.
    pub fn with_trusted_proxies(mut self, proxies: TrustedProxies) -> Result<Self, ServerError> {
        if let Some(ids) = &self.request_ids {
            ids.check(&proxies)?;
        }
        self.trusted_proxies = proxies;
        Ok(self)
    }

    /// Gives every request an ID, as [`Server::with_request_ids`](crate::Server::with_request_ids) does.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::IncomingRequestIdsUntrusted`] when `ids` trust incoming IDs and
    /// the [trusted proxies](Self::with_trusted_proxies), set first, name no peer.
    pub fn with_request_ids(mut self, ids: RequestIds) -> Result<Self, ServerError> {
        ids.check(&self.trusted_proxies)?;
        self.request_ids = Some(ids);
        Ok(self)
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
        let (mut response, span) = self.call(request).await;
        frame_like_hyper(&mut response, head);
        let tasks = take_background_tasks(&mut response);
        let panics = self.panics;
        let timeout = self.background_task_timeout;
        response.map(|body| Body::from_stream(Streamed::new(body, tasks, timeout, panics, span)))
    }

    /// Runs the handler's shutdown.
    pub async fn stop(self) {
        self.handler.shutdown().await;
    }

    // the response, and the request's span its body and tasks are run inside
    async fn call(&self, mut request: Request) -> (Response, Span) {
        let from_trusted_proxy = self
            .trusted_proxies
            .trusts_peer(Peer::Address(IN_PROCESS_CLIENT));
        let Some(given) = self
            .request_ids
            .as_ref()
            .and_then(|ids| ids.give(&mut request, from_trusted_proxy))
        else {
            return (self.answer(request).await, Span::none());
        };
        let span = given.span();
        let mut response = self.answer(request).instrument(span.clone()).await;
        given.echo(&mut response);
        (response, span)
    }

    async fn answer(&self, mut request: Request) -> Response {
        let mut connection = Connection::new(IN_PROCESS_CLIENT, IN_PROCESS_SERVER);
        connection.scheme = into_origin_form(&mut request);
        self.trusted_proxies
            .apply(&mut connection, request.headers());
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
        // handed out in small pieces, as a body arrives from a socket, and timed from its end as the server times it
        #[cfg(feature = "multipart")]
        let (head, body, body_end) = if reading.is_streamed() && !body.is_empty() {
            let mut head = head;
            let deadline = read_deadline(reading.read_timeout_or(self.body_read_timeout));
            let (chunks, body_end) =
                BodyChunks::from_bytes(body, CHUNK_SIZE).limited(usize::MAX, deadline);
            UnreadBody::add_to(chunks, &mut head.extensions);
            (head, Bytes::new(), Some(body_end))
        } else {
            (head, body, None)
        };
        let request = Request::from_parts(head, body);
        let answering = async {
            match self.panics {
                Panics::Reach => self.handler.call(request).await,
                Panics::Answer500 => call_catching_panics(&self.handler, request).await,
            }
        };
        let Some(timeout) = self.request_timeout else {
            return answering.await;
        };
        let timer = async {
            #[cfg(feature = "multipart")]
            if let Some(body_end) = body_end {
                body_end.wait().await;
            }
            tokio::time::sleep(timeout).await;
        };
        tokio::select! {
            biased;
            response = answering => response,
            () = timer => timed_out(timeout),
        }
    }
}

fn checked(
    setting: ServerSetting,
    timeout: Option<Duration>,
) -> Result<Option<Duration>, ServerError> {
    if let Some(timeout) = timeout {
        check_timeout(setting, timeout, SHORTEST_TIMEOUT)?;
    }
    Ok(timeout)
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
