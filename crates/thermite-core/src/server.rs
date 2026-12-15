mod access;
mod client_left;
mod error;
mod idle;
#[cfg(feature = "test-client")]
mod in_process;
mod linger;
mod listener;
mod panic;
mod request_id;
mod response_body;
mod settings;
mod slots;
mod tasks;

use std::convert::Infallible;
use std::error::Error;
use std::fmt::Display;
use std::future::{Future, pending};
use std::net::SocketAddr;
#[cfg(unix)]
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
#[cfg(feature = "multipart")]
use futures_util::StreamExt;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::body::{Body, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, ToSocketAddrs};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinSet};
use tracing::{Instrument, Span};

use crate::background::{Task, take_background_tasks};
use crate::connection::{Connection, RootPath, TrustedProxies};
use crate::handler::{RequestHandler, Response};
#[cfg(feature = "multipart")]
use crate::request_body::{BodyChunks, UnreadBody};
use crate::request_body::{BodyRefusal, ServerBodyLimit};
use crate::response::{body_refused, service_unavailable};
use crate::shutdown::Shutdown;
#[cfg(feature = "websocket")]
use crate::websocket::{Session, take_session};
use access::AccessLog;
use client_left::reset_by_the_client;
use idle::{ConnectionPhase, TimedStream};
#[cfg(unix)]
use listener::UnixSocket;
use listener::{Accepted, Listener};
use panic::call_catching_panics;
#[cfg(feature = "websocket")]
use panic::run_session_catching_panics;
use request_id::GivenId;
use response_body::ResponseBody;
use settings::{RequestLimits, Settings};
use slots::{Slot, Slots};
use tasks::ResponseTasks;

pub use error::{ServerError, ServerSetting};
#[cfg(feature = "test-client")]
pub use in_process::InProcessServer;
#[cfg(all(feature = "test-client", feature = "websocket"))]
pub use in_process::{InProcessWebSocket, WebSocketHandshake};
pub use request_id::{RequestId, RequestIds};

const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);
// only the server's own user may connect until a mode is given
#[cfg(unix)]
const DEFAULT_SOCKET_PERMISSIONS: u32 = 0o600;

/// An HTTP/1.1 server, part of the program it serves.
///
/// It serves any [`RequestHandler`], such as an app, and logs each request at the
/// `info` level of `tracing`. It listens on a TCP address, or on Unix systems on a Unix
/// socket.
///
/// ```no_run
/// use std::time::Duration;
///
/// use thermite_core::{Request, Response, Server, ServerError};
///
/// # async fn serve() -> Result<(), ServerError> {
/// let server = Server::bind("127.0.0.1:8000")
///     .await?
///     .with_shutdown_timeout(Duration::from_secs(8));
/// server
///     .serve(|_request: Request| async { Response::new("Hello".into()) })
///     .await
/// # }
/// ```
#[derive(Debug)]
pub struct Server {
    listener: Listener,
    settings: Settings,
    requests: RequestSettings,
}

// what the server tells each request about where it came from
#[derive(Debug, Clone, Default)]
struct RequestSettings {
    root_path: Option<RootPath>,
    trusted_proxies: TrustedProxies,
    request_ids: Option<RequestIds>,
}

impl RequestSettings {
    // what the request is told before anything reads it: where it came from, and its ID
    fn add_to<Body>(
        &self,
        accepted: Connection,
        request: &mut http::Request<Body>,
    ) -> (Connection, Option<GivenId>) {
        let from_trusted_proxy = self.trusted_proxies.trusts_peer(accepted.client);
        let mut connection = accepted;
        self.trusted_proxies
            .apply(&mut connection, request.headers());
        connection.add_to(request);
        if let Some(root_path) = &self.root_path {
            root_path.add_to(request);
        }
        let given_id = self
            .request_ids
            .as_ref()
            .and_then(|ids| ids.give(request, from_trusted_proxy));
        (connection, given_id)
    }
}

impl Server {
    /// Listens on `address`, such as `"127.0.0.1:8000"`; port 0 picks a free port.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Bind`] when the address cannot be bound.
    pub async fn bind(address: impl ToSocketAddrs + Display) -> Result<Self, ServerError> {
        let shown_address = address.to_string();
        let listener = TcpListener::bind(address)
            .await
            .map_err(|source| ServerError::Bind {
                address: shown_address,
                source,
            })?;
        Ok(Self::on(Listener::Tcp(listener)))
    }

    /// Serves on a listener made elsewhere, such as one shared between processes.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Listener`] when the listener cannot be made non-blocking or handed to tokio.
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)] // tokio panics outside a runtime, which being async rules out
    pub async fn from_std(listener: std::net::TcpListener) -> Result<Self, ServerError> {
        listener
            .set_nonblocking(true)
            .map_err(ServerError::Listener)?;
        let listener = TcpListener::from_std(listener).map_err(ServerError::Listener)?;
        Ok(Self::on(Listener::Tcp(listener)))
    }

    /// Listens on a Unix socket made at `path`, for a proxy on the same machine such as nginx.
    ///
    /// Nothing may exist at `path` yet, not even a socket an earlier server left behind, so a
    /// server never takes the place of another that is still running; remove a stale file
    /// before starting. A relative path is made absolute against the working directory as it
    /// binds. Only the server's own user may connect, as the socket gets the permissions
    /// `0o600`; [`bind_unix_with_permissions`](Self::bind_unix_with_permissions) opens it to
    /// a group, such as one the proxy's user is in.
    ///
    /// The server removes the file when it stops or is dropped, unless something else has
    /// taken its place; only a process that is killed leaves it behind. The socket's peers
    /// have no address: [`client_address`](crate::client_address) is `None` for their
    /// requests, and the headers of a proxy are believed only once
    /// [`TrustedProxies::with_unix_socket`] says so.
    ///
    /// ```no_run
    /// use thermite_core::{Request, Response, Server, ServerError};
    ///
    /// # async fn serve() -> Result<(), ServerError> {
    /// Server::bind_unix("/run/app/app.sock")
    ///     .await?
    ///     .serve(|_request: Request| async { Response::new("Hello".into()) })
    ///     .await
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Bind`] when the socket cannot be made, such as when something
    /// exists at `path`, its directory doesn't, or the path is too long for a socket.
    #[cfg(unix)]
    pub async fn bind_unix(path: impl AsRef<Path>) -> Result<Self, ServerError> {
        Self::bind_unix_with_permissions(path, DEFAULT_SOCKET_PERMISSIONS).await
    }

    /// Listens on a Unix socket made at `path`, as [`bind_unix`](Self::bind_unix) does, with the permissions `mode` in place of `0o600`.
    ///
    /// Connecting takes write permission on the socket, so `0o660` lets in the users of the
    /// socket's group, which is the server's own group, or the directory's when the directory
    /// has the setgid bit.
    ///
    /// ```no_run
    /// use thermite_core::{Request, Response, Server, ServerError};
    ///
    /// # async fn serve() -> Result<(), ServerError> {
    /// Server::bind_unix_with_permissions("/run/app/app.sock", 0o660)
    ///     .await?
    ///     .serve(|_request: Request| async { Response::new("Hello".into()) })
    ///     .await
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::SocketPermissions`] for a mode with bits outside `0o777`, before
    /// anything is made, and [`ServerError::Bind`] as [`bind_unix`](Self::bind_unix) does.
    #[cfg(unix)]
    pub async fn bind_unix_with_permissions(
        path: impl AsRef<Path>,
        mode: u32,
    ) -> Result<Self, ServerError> {
        let socket = UnixSocket::bind(path.as_ref(), mode).await?;
        Ok(Self::on(Listener::Unix(socket)))
    }

    /// Serves on a Unix socket listener made elsewhere, such as one handed over by systemd; its file is left to what made it.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Listener`] when the listener cannot be made non-blocking or handed to tokio.
    #[cfg(unix)]
    #[allow(clippy::unused_async, clippy::unused_async_trait_impl)] // tokio panics outside a runtime, which being async rules out
    pub async fn from_std_unix(
        listener: std::os::unix::net::UnixListener,
    ) -> Result<Self, ServerError> {
        let socket = UnixSocket::from_std(listener)?;
        Ok(Self::on(Listener::Unix(socket)))
    }

    fn on(listener: Listener) -> Self {
        Self {
            listener,
            settings: Settings::default(),
            requests: RequestSettings::default(),
        }
    }

    /// How long a graceful shutdown waits for requests in progress, 30 seconds by default.
    ///
    /// Zero drops what is in progress at once. A timeout longer than 365 days makes serving
    /// fail with [`ServerError::TimeoutOutOfRange`].
    #[must_use]
    pub fn with_shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.settings.shutdown_timeout = timeout;
        self
    }

    /// How many connections the server serves at once, 10,000 by default.
    ///
    /// A connection counts until it closes and the background tasks of its responses have run,
    /// and a WebSocket until it closes. At the limit the server stops accepting connections
    /// until one closes, so a new client waits in the system's queue of pending connections
    /// instead of being answered 503. `None` turns the limit off. A limit of 0,
    /// or past what tokio can count, makes serving fail with [`ServerError::LimitOutOfRange`].
    #[must_use]
    pub fn with_connection_limit(mut self, connections: impl Into<Option<usize>>) -> Self {
        self.settings.connection_limit = connections.into();
        self
    }

    /// The largest request head in bytes, its request line and headers, 64 KiB by default; a larger one is answered with 431.
    ///
    /// A request target longer than 65,534 bytes is answered with 414, but a head size limit
    /// under about 66 KiB, the default included, is reached first. A limit under 8 KiB, the
    /// smallest buffer hyper reads with, makes serving fail with
    /// [`ServerError::LimitOutOfRange`].
    #[must_use]
    pub fn with_head_size_limit(mut self, bytes: usize) -> Self {
        self.settings.head_size_limit = bytes;
        self
    }

    /// How long a client may take to send a request's head, 30 seconds by default; a slower one has its connection closed.
    ///
    /// A new connection's first request counts from when the connection opens, and a later
    /// one from its first byte, the wait before that being the
    /// [keep-alive timeout](Self::with_keep_alive_timeout). `None` turns it off. A timeout of
    /// zero or longer than 365 days makes serving fail with [`ServerError::TimeoutOutOfRange`],
    /// as do the server's other timeouts, of which only the shutdown's may be zero.
    #[must_use]
    pub fn with_header_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.stream.header_read = timeout.into();
        self
    }

    /// How long a keep-alive connection may wait for its next request, 5 seconds by default; then it is closed.
    ///
    /// Behind a gateway that keeps a pool of connections to the app, this has to outlast the
    /// gateway's own idle timeout, or the gateway may send a request on a connection as it
    /// closes. `None` turns it off.
    #[must_use]
    pub fn with_keep_alive_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.stream.keep_alive = timeout.into();
        self
    }

    /// How long a response may wait for the client to take any of it, 30 seconds by default; then the connection is closed.
    ///
    /// It counts the time without progress, from a write the client's connection can't take
    /// until it takes some of it, so a large download read at any pace keeps its connection,
    /// while a client that stops reading loses it, its response cut short. A client that
    /// keeps taking a little at a time within the timeout is bounded only by the
    /// [connection limit](Self::with_connection_limit). A WebSocket isn't timed by it, its
    /// pings doing the same. `None` turns it off.
    #[must_use]
    pub fn with_write_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.stream.write = timeout.into();
        self
    }

    /// The largest request body in bytes for a request whose handler sets no other limit, 2 MiB by default; a longer one is answered with 413.
    ///
    /// A handler can set another limit for a request from its head through
    /// [`RequestHandler::body_reading`], as a [`Router`](crate::Router) does for a route with
    /// [its own](crate::RouteDescription::with_body_limit). A larger limit may also need a longer
    /// [body read timeout](Self::with_body_read_timeout), which holds for every request.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.settings.requests.body = bytes;
        self
    }

    /// How long a client may take to send a request's body once its head is in, 30 seconds by default.
    ///
    /// A slower body is answered with 408 `{"detail":"Request Timeout"}` and the connection
    /// closed, before the app sees the request. `None` turns it off.
    #[must_use]
    pub fn with_body_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.requests.body_read_timeout = timeout.into();
        self
    }

    /// How long the app may take to answer once a request's body is read, until its response's head is ready, 60 seconds by default.
    ///
    /// A slower answer is dropped and replaced by 503 `{"detail":"Service Unavailable"}`.
    /// A streamed body, such as server-sent events, and a WebSocket are not cut once they have
    /// started. `None` turns it off.
    #[must_use]
    pub fn with_request_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.requests.request_timeout = timeout.into();
        self
    }

    /// How many responses' background tasks a connection runs at once, 16 by default.
    ///
    /// A response's tasks run once it is sent, beside the next requests on its connection.
    /// With this many responses' tasks still running, the next request's head is read but its
    /// body isn't, nor is the app called, until one of them ends, so a client sending requests
    /// faster than their tasks finish is slowed down rather than answered with an error. The
    /// limit holds per connection, so across the server it is at most this times the
    /// [connection limit](Self::with_connection_limit). `None` turns the limit off. A limit of 0, or past what tokio can count, makes serving fail with
    /// [`ServerError::LimitOutOfRange`]. `InProcessServer` answers each request as if on a
    /// connection of its own and runs its response's tasks before the body ends, so it has no
    /// such limit.
    #[must_use]
    pub fn with_background_task_limit(mut self, responses: impl Into<Option<usize>>) -> Self {
        self.settings.background_tasks.limit = responses.into();
        self
    }

    /// How long a response's background tasks may run in all, 5 minutes by default.
    ///
    /// Past it the task running is dropped and those after it are skipped, with a warning,
    /// as after a panic. It also bounds how long a request waits for the
    /// [background task limit](Self::with_background_task_limit). `None` turns it off.
    #[must_use]
    pub fn with_background_task_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.background_tasks.timeout = timeout.into();
        self
    }

    /// How long a connection the server closes may go on reading what the client still sends, 2 seconds by default.
    ///
    /// Closing a connection with part of a request unread, such as the rest of a body answered
    /// with 413 or 408, would reset it, and a client still sending could lose the answer before
    /// reading it. So the server stops writing, then reads and discards until the client closes,
    /// the [linger limit](Self::with_linger_limit) is passed or this timeout passes. A WebSocket
    /// closes with its own handshake instead. A connection lingering still counts against the
    /// [connection limit](Self::with_connection_limit), and a graceful shutdown waits for it
    /// only within the shutdown timeout. `None` turns the timeout off.
    #[must_use]
    pub fn with_linger_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings.linger.timeout = timeout.into();
        self
    }

    /// How many bytes a connection the server closes may read and discard while it lingers, 1 MiB by default; one past it closes the connection.
    ///
    /// The [linger timeout](Self::with_linger_timeout) tells why the server lingers. `None`
    /// turns the limit off. A limit of 0 makes serving fail with
    /// [`ServerError::LimitOutOfRange`].
    #[must_use]
    pub fn with_linger_limit(mut self, bytes: impl Into<Option<usize>>) -> Self {
        self.settings.linger.bytes = bytes.into();
        self
    }

    /// Tells the app it is served under `path`, a prefix the proxy in front strips before passing a request on.
    ///
    /// Routes still match the path the proxy sends, without the prefix, while the docs pages,
    /// [`base_url`](crate::base_url) and `url_for` put it back, so the links they make go
    /// through the proxy. A missing leading `/` is added and a trailing one dropped; `""` or
    /// `"/"` is no prefix.
    #[must_use]
    pub fn with_root_path(mut self, path: impl AsRef<str>) -> Self {
        self.requests.root_path = RootPath::new(path.as_ref());
        self
    }

    /// Believes the `X-Forwarded-For` and `X-Forwarded-Proto` headers of requests from `proxies`.
    ///
    /// A request from one of them gets its [client address](crate::client_address) and
    /// [scheme](crate::scheme) from those headers. By default the server trusts no proxy,
    /// not even `127.0.0.1`, so an app reachable without the proxy can't be fooled by the headers.
    #[must_use]
    pub fn with_trusted_proxies(mut self, proxies: TrustedProxies) -> Self {
        self.requests.trusted_proxies = proxies;
        self
    }

    /// Gives every request an ID, as `ids` tells; none by default.
    ///
    /// The request holds it as a [`RequestId`] in its extensions, and every response carries it
    /// in the header, those the server answers by itself included, such as a 413 or the 500 for
    /// a handler that panicked; a header of that name the app put on the response is replaced.
    /// The app's work on the request, its response body, its background tasks and its
    /// WebSocket, and the access log line, run inside a span `request` under the target
    /// `thermite::request`, which records the ID as `request_id`. Serving fails with
    /// [`ServerError::IncomingRequestIdsUntrusted`] when `ids` trust incoming IDs and the
    /// [trusted proxies](Self::with_trusted_proxies) name no peer.
    #[must_use]
    pub fn with_request_ids(mut self, ids: RequestIds) -> Self {
        self.requests.request_ids = Some(ids);
        self
    }

    /// The address the server listens on, which names the port picked for port 0.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::LocalAddress`] when the system cannot report it, or for a server
    /// on a Unix socket, which has no address.
    pub fn local_address(&self) -> Result<SocketAddr, ServerError> {
        self.listener.local_address()
    }

    /// The path of the Unix socket the server listens on; `None` for a server on a TCP address, or on a socket without a path.
    #[cfg(unix)]
    #[must_use]
    pub fn local_path(&self) -> Option<&Path> {
        match &self.listener {
            Listener::Unix(socket) => socket.path(),
            Listener::Tcp(_) => None,
        }
    }

    /// Serves `handler` until the process ends.
    ///
    /// A Unix socket's file stays behind when the process is killed, as after a crash.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] or [`ServerError::LimitOutOfRange`] for a
    /// setting out of range, a `ServerError` naming trusted proxies that no peer of the
    /// listener can be, or [`ServerError::IncomingRequestIdsUntrusted`], before the handler
    /// starts, and [`ServerError::Startup`] when the handler fails to start.
    pub async fn serve(self, handler: impl RequestHandler) -> Result<(), ServerError> {
        self.serve_with_shutdown(handler, pending::<()>).await
    }

    /// Serves `handler` until the future `shutdown_requested` returns finishes, then shuts down gracefully.
    ///
    /// The server stops accepting connections, lets requests in progress finish within the
    /// shutdown timeout, and WebSockets (with the `websocket` feature) close with 1012. A
    /// second shutdown request skips what is left of the wait. The file of a Unix
    /// socket from `bind_unix`, on Unix systems, is removed as the server stops accepting.
    ///
    /// `shutdown_requested` is first called before the handler's startup, so a request heard
    /// while the app starts stops it from serving: the startup is let finish within the
    /// shutdown timeout, so the resources it started are stopped by the handler's shutdown,
    /// and a second request, or the timeout passing, drops it instead.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] or [`ServerError::LimitOutOfRange`] for a
    /// setting out of range, a `ServerError` naming trusted proxies that no peer of the
    /// listener can be, or [`ServerError::IncomingRequestIdsUntrusted`], before the handler
    /// starts, and [`ServerError::Startup`] when the handler fails to start.
    pub async fn serve_with_shutdown<Requested: Future<Output = ()>>(
        self,
        handler: impl RequestHandler,
        mut shutdown_requested: impl FnMut() -> Requested,
    ) -> Result<(), ServerError> {
        if let Err(error) = self.check() {
            self.listener.close().await;
            return Err(error);
        }
        let mut shutdown = std::pin::pin!(shutdown_requested());
        {
            let mut starting = std::pin::pin!(handler.startup());
            // a startup that has ended is taken first, so its outcome is never lost to a request
            tokio::select! {
                biased;
                started = &mut starting => if let Err(error) = started {
                    self.listener.close().await;
                    return Err(ServerError::Startup(error));
                },
                () = &mut shutdown => {
                    self.listener.close().await;
                    let timeout = self.settings.shutdown_timeout;
                    return stop_while_starting(starting, &handler, timeout, shutdown_requested).await;
                }
            }
        }
        let serving = Serving {
            builder: http1_builder(&self.settings),
            handler: Arc::new(handler),
            requests: Arc::new(self.requests),
            settings: self.settings,
        };
        let connection_limit = Slots::new(self.settings.connection_limit);
        let (stopping, stopped) = watch::channel(false);
        let mut connections = JoinSet::new();

        loop {
            // another branch finishing drops this future and the slot it took, which the next turn takes again
            let accepting = async {
                let slot = connection_limit.acquire().await;
                (slot, self.listener.accept().await)
            };
            tokio::select! {
                (slot, accepted) = accepting => match accepted {
                    Ok(Accepted::Tcp(stream, connection)) => {
                        connections.spawn(serving.connection(
                            stream,
                            connection,
                            Shutdown::new(stopped.clone()),
                            slot,
                        ));
                    }
                    #[cfg(unix)]
                    Ok(Accepted::Unix(stream, connection)) => {
                        connections.spawn(serving.connection(
                            stream,
                            connection,
                            Shutdown::new(stopped.clone()),
                            slot,
                        ));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "failed to accept a connection");
                        // errors such as too many open files repeat at once, so wait instead of spinning
                        tokio::select! {
                            () = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                            () = &mut shutdown => break,
                        }
                    }
                },
                Some(finished) = connections.join_next() => log_if_failed(finished),
                () = &mut shutdown => break,
            }
        }

        // connections finish the request they are on, and WebSockets close with 1012
        stopping.send_replace(true);
        self.listener.close().await;
        let stopping = async {
            // a connection still runs the background tasks of its responses
            let finishing = async {
                while let Some(finished) = connections.join_next().await {
                    log_if_failed(finished);
                }
            };
            if tokio::time::timeout(self.settings.shutdown_timeout, finishing)
                .await
                .is_err()
            {
                tracing::warn!(
                    remaining = connections.len(),
                    "shutdown timeout passed, closing the remaining connections and their tasks"
                );
            }
            connections.shutdown().await;
            serving.handler.shutdown().await;
        };
        tokio::select! {
            () = stopping => {}
            () = shutdown_requested() => {
                tracing::warn!("shutdown forced, skipping what was left of it");
            }
        }
        Ok(())
    }
}

impl Server {
    fn check(&self) -> Result<(), ServerError> {
        self.settings.check()?;
        if let Some(ids) = &self.requests.request_ids {
            ids.check(&self.requests.trusted_proxies)?;
        }
        #[cfg(unix)]
        self.listener.check_trust(&self.requests.trusted_proxies)?;
        Ok(())
    }
}

async fn stop_while_starting<Requested: Future<Output = ()>>(
    starting: Pin<&mut impl Future<Output = Result<(), Box<dyn Error + Send + Sync>>>>,
    handler: &impl RequestHandler,
    timeout: Duration,
    mut shutdown_requested: impl FnMut() -> Requested,
) -> Result<(), ServerError> {
    let stopping = async {
        match tokio::time::timeout(timeout, starting).await {
            Ok(Ok(())) => handler.shutdown().await,
            Ok(Err(error)) => return Err(ServerError::Startup(error)),
            Err(_) => {
                tracing::warn!(
                    "shutdown timeout passed while the app was starting, dropping its startup"
                );
            }
        }
        Ok(())
    };
    tokio::select! {
        biased;
        stopped = stopping => stopped,
        () = shutdown_requested() => {
            tracing::warn!("shutdown forced, skipping what was left of it");
            Ok(())
        }
    }
}

// hyper's own header read timeout also runs while a connection waits for its next request, so TimedStream times both
fn http1_builder(settings: &Settings) -> http1::Builder {
    let mut builder = http1::Builder::new();
    builder
        .header_read_timeout(None)
        .max_buf_size(settings.head_size_limit);
    builder
}

// what every connection is served with
struct Serving<Handler> {
    builder: http1::Builder,
    handler: Arc<Handler>,
    requests: Arc<RequestSettings>,
    settings: Settings,
}

impl<Handler: RequestHandler> Serving<Handler> {
    fn connection<Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        stream: Stream,
        accepted: Connection,
        shutdown: Shutdown,
        slot: Slot,
    ) -> impl Future<Output = ()> + Send + 'static {
        let (sent, mut received) = mpsc::unbounded_channel::<Task>();
        #[cfg(feature = "websocket")]
        let session_shutdown = shutdown.clone();
        let phase = ConnectionPhase::new();
        let stream = TimedStream::new(
            stream,
            phase.clone(),
            self.settings.stream,
            self.settings.linger,
        );
        let handler = Arc::clone(&self.handler);
        let settings = Arc::clone(&self.requests);
        let limits = self.settings.requests;
        let task_slots = Slots::new(self.settings.background_tasks.limit);
        let task_timeout = self.settings.background_tasks.timeout;
        let service = service_fn(move |mut request: http::Request<Incoming>| {
            phase.request_started();
            let handler = Arc::clone(&handler);
            let task_slots = task_slots.clone();
            let sent = sent.clone();
            #[cfg(feature = "websocket")]
            let shutdown = session_shutdown.clone();
            let phase = phase.clone();
            let (connection, given_id) = settings.add_to(accepted, &mut request);
            let span = given_id.as_ref().map_or_else(Span::none, GivenId::span);
            async move {
                // started first, so a request dropped while it waits for a task place is logged too
                let mut access = AccessLog::start(connection.client, &request, &span);
                // taken before the body is read and the app called, so with every place taken the request waits
                let task_slot = task_slots.acquire().await;
                // taken out in either build, so the app sees the same request with or without WebSockets
                let upgrade = request.extensions_mut().remove::<OnUpgrade>();
                #[cfg(not(feature = "websocket"))]
                drop(upgrade);
                let mut response = handle_request(&handler, request, limits, &phase)
                    .instrument(span.clone())
                    .await;
                if let Some(given) = &given_id {
                    given.echo(&mut response);
                }
                // a client that left is sent nothing, so its request is logged as cut off
                if let Some(access) = &mut access
                    && !phase.has_client_left()
                {
                    access.responded(response.status(), response.headers());
                }
                #[cfg(feature = "websocket")]
                if let (Some(session), Some(upgrade)) = (take_session(&mut response), upgrade) {
                    phase.upgraded();
                    let running = run_session(session, upgrade, shutdown).instrument(span.clone());
                    let _ = sent.send(Box::pin(running));
                }
                let tasks = ResponseTasks::new(
                    take_background_tasks(&mut response),
                    task_slot,
                    task_timeout,
                );
                Ok::<_, Infallible>(
                    response.map(|body| ResponseBody::new(body, tasks, sent, phase, access, span)),
                )
            }
        });
        let connection = self.builder.serve_connection(TokioIo::new(stream), service);
        #[cfg(feature = "websocket")]
        let connection = connection.with_upgrades();
        let serving = async move {
            let mut connection = std::pin::pin!(connection);
            let mut shutdown = shutdown;
            let finished = tokio::select! {
                finished = connection.as_mut() => finished,
                () = shutdown.requested() => {
                    connection.as_mut().graceful_shutdown();
                    connection.await
                }
            };
            if let Err(error) = finished {
                tracing::debug!(%error, peer = %accepted.client, "connection ended with an error");
            }
        };
        // one response's tasks run in order, beside those of the others and the WebSockets; dropping the set aborts them
        let running = async move {
            let mut running = JoinSet::new();
            loop {
                tokio::select! {
                    // the channel closes once the connection and the last of its responses are dropped
                    received_task = received.recv() => match received_task {
                        Some(task) => {
                            running.spawn(task);
                        }
                        None => break,
                    },
                    Some(_) = running.join_next() => {}
                }
            }
            while running.join_next().await.is_some() {}
        };

        async move {
            tokio::join!(serving, running);
            // the connection counts against the limit until its tasks and WebSockets are done
            drop(slot);
        }
    }
}

#[cfg(feature = "websocket")]
async fn run_session(session: Session, upgrade: OnUpgrade, shutdown: Shutdown) {
    let upgraded = match upgrade.await {
        Ok(upgraded) => upgraded,
        // the client went away before the 101 was sent
        Err(error) => {
            tracing::debug!(%error, "a WebSocket connection was not upgraded");
            return;
        }
    };
    session
        .run(
            Box::new(TokioIo::new(upgraded)),
            shutdown,
            run_session_catching_panics,
        )
        .await;
}

fn log_if_failed(finished: Result<(), JoinError>) {
    if let Err(error) = finished {
        tracing::error!(%error, "a connection task panicked");
    }
}

async fn handle_request(
    handler: &Arc<impl RequestHandler>,
    request: http::Request<Incoming>,
    limits: RequestLimits,
    phase: &ConnectionPhase,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let reading = handler.body_reading(&parts);
    let limit = reading.limit().unwrap_or(limits.body);
    let read_timeout = reading.read_timeout_or(limits.body_read_timeout);
    parts.extensions.insert(ServerBodyLimit(limits.body));
    #[cfg(feature = "multipart")]
    if reading.is_streamed() {
        return answer_streamed(handler, parts, body, limit, read_timeout, limits, phase).await;
    }
    let body = match read_body(body, limit, read_timeout, phase).await {
        Ok(body) => body,
        Err(refusal) => return body_refused(refusal),
    };
    let answering = call_catching_panics(handler, http::Request::from_parts(parts, body));
    match limits.request_timeout {
        None => answering.await,
        Some(timeout) => tokio::time::timeout(timeout, answering)
            .await
            .unwrap_or_else(|_| timed_out(timeout)),
    }
}

// the body left in the request for the router to read as it arrives, and the request timed only once it has ended or its read deadline passed
#[cfg(feature = "multipart")]
async fn answer_streamed(
    handler: &Arc<impl RequestHandler>,
    mut parts: http::request::Parts,
    body: Incoming,
    limit: usize,
    read_timeout: Option<Duration>,
    limits: RequestLimits,
    phase: &ConnectionPhase,
) -> Response {
    // a declared length is refused before any of the body is read
    if body.size_hint().lower() > limit as u64 {
        return body_refused(BodyRefusal::TooLarge);
    }
    let phase = phase.clone();
    let chunks = BodyChunks::new(body.into_data_stream().map(move |chunk| {
        chunk.map_err(|error| {
            if reset_by_the_client(&error) {
                phase.client_left();
            }
            tracing::debug!(%error, "failed to read the request body");
            BodyRefusal::Unreadable
        })
    }));
    // fixed as the head arrives, so the body's time runs whether or not anything reads it
    let deadline = read_deadline(read_timeout);
    let (chunks, body_end) = chunks.limited(limit, deadline);
    UnreadBody::add_to(chunks, &mut parts.extensions);
    let answering = call_catching_panics(handler, http::Request::from_parts(parts, Bytes::new()));
    let Some(timeout) = limits.request_timeout else {
        return answering.await;
    };
    let timer = async {
        body_end.wait().await;
        tokio::time::sleep(timeout).await;
    };
    tokio::select! {
        biased;
        response = answering => response,
        () = timer => timed_out(timeout),
    }
}

// fixed as the head arrives; one past what the clock can count is never reached
#[cfg(feature = "multipart")]
fn read_deadline(timeout: Option<Duration>) -> Option<tokio::time::Instant> {
    timeout.and_then(|timeout| tokio::time::Instant::now().checked_add(timeout))
}

fn timed_out(timeout: Duration) -> Response {
    tracing::warn!(?timeout, "the app took longer than the request timeout");
    service_unavailable()
}

async fn read_body(
    body: Incoming,
    limit: usize,
    timeout: Option<Duration>,
    phase: &ConnectionPhase,
) -> Result<Bytes, BodyRefusal> {
    // a declared length is refused before any of the body is read
    if body.size_hint().lower() > limit as u64 {
        return Err(BodyRefusal::TooLarge);
    }
    // so a request without a body sets no timer
    if body.is_end_stream() {
        return Ok(Bytes::new());
    }
    let reading = Limited::new(body, limit).collect();
    let read = match timeout {
        None => reading.await,
        Some(timeout) => tokio::time::timeout(timeout, reading)
            .await
            .map_err(|_| BodyRefusal::TimedOut)?,
    };
    match read {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(error) if error.is::<LengthLimitError>() => Err(BodyRefusal::TooLarge),
        Err(error) => {
            if reset_by_the_client(error.as_ref()) {
                phase.client_left();
            }
            tracing::debug!(%error, "failed to read the request body");
            Err(BodyRefusal::Unreadable)
        }
    }
}
