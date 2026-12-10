use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::Stream;
use http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::oneshot;

use super::accept::{AcceptKey, WebSocketAccept, accepted, requested_subprotocols};
use super::driver::Handle;
use super::exception::WebSocketException;
use super::halves::{WebSocketReceiver, WebSocketSender};
use super::limits::WebSocketLimits;
use super::session::{Decision, Session, attach_session};
use super::{CloseCode, Message, WebSocketDisconnect};
use crate::arguments::Arguments;
use crate::handler::{Request, Response};
use crate::handshake::refusal;
use crate::response::internal_server_error;

/// What a WebSocket route of a [`Router`](crate::Router) calls, with the handshake, its validated [`Arguments`] and the unanswered [`WebSocket`].
///
/// A closure from all three to a future giving `()` is one; a handler that ends with a
/// [`WebSocketException`] implements the trait itself.
pub trait WebSocketHandler: Send + Sync + 'static {
    /// Handles the WebSocket: accepts or denies it, then talks on it until done.
    ///
    /// An `Err` after accepting closes the connection with the exception's code and reason; one
    /// before accepting or denying answers the handshake with an empty 403.
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> impl Future<Output = Result<(), WebSocketException>> + Send;
}

impl<Function, Output> WebSocketHandler for Function
where
    Function: Fn(Request, Arguments, WebSocket) -> Output + Send + Sync + 'static,
    Output: Future<Output = ()> + Send,
{
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> impl Future<Output = Result<(), WebSocketException>> + Send {
        let running = self(request, arguments, socket);
        async move {
            running.await;
            Ok(())
        }
    }
}

// the handler's future, which outlives the request once the connection is upgraded
pub(crate) type Running = Pin<Box<dyn Future<Output = Result<(), WebSocketException>> + Send>>;

// WebSocketHandler returns impl Future, which rules out dyn WebSocketHandler, so storage goes through this
pub(crate) trait BoxedWebSocketHandler: Send + Sync + 'static {
    fn call_boxed(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> Pin<Box<dyn Future<Output = Result<(), WebSocketException>> + Send + '_>>;
}

impl<Handler: WebSocketHandler> BoxedWebSocketHandler for Handler {
    fn call_boxed(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> Pin<Box<dyn Future<Output = Result<(), WebSocketException>> + Send + '_>> {
        Box::pin(self.call(request, arguments, socket))
    }
}

// runs the handler until it accepts or denies the handshake, which decides what the request answers
pub(crate) async fn open(
    handler: &Arc<dyn BoxedWebSocketHandler>,
    request: Request,
    arguments: Arguments,
    key: AcceptKey,
    limits: WebSocketLimits,
) -> Response {
    let (decided, mut decision) = oneshot::channel();
    let (hand_over, handed_over) = oneshot::channel();
    let socket = WebSocket {
        subprotocols: requested_subprotocols(&request),
        decided,
        handed_over,
    };
    let handler = Arc::clone(handler);
    let mut running: Running =
        Box::pin(async move { handler.call_boxed(request, arguments, socket).await });
    let decided = tokio::select! {
        biased;
        decided = &mut decision => Ok(decided),
        finished = &mut running => Err(finished),
    };
    match decided {
        Ok(Ok(Decision::Accept(accept))) => {
            let mut response = accepted(key, accept);
            attach_session(
                &mut response,
                Session {
                    handler: running,
                    hand_over,
                    limits,
                },
            );
            response
        }
        // the rest of the handler runs before the answer, since whatever the answer carries may be replaced on the way out
        Ok(Ok(Decision::Deny(response))) => {
            let _ = running.await;
            response
        }
        Ok(Err(_)) => undecided(
            running.await,
            "a WebSocket handler dropped its socket before deciding the handshake",
        ),
        Err(finished) => {
            if let Ok(Decision::Deny(response)) = decision.try_recv() {
                return response;
            }
            undecided(
                finished,
                "a WebSocket handler returned without deciding the handshake",
            )
        }
    }
}

// like uvicorn, which answers a close before accepting with 403, and a handler that returns without either with 500
fn undecided(finished: Result<(), WebSocketException>, error: &'static str) -> Response {
    if let Err(exception) = finished {
        tracing::debug!(
            code = exception.code().as_u16(),
            "a WebSocket handler raised an exception before accepting"
        );
        refusal(StatusCode::FORBIDDEN)
    } else {
        tracing::error!("{error}");
        internal_server_error()
    }
}

/// A WebSocket whose handshake is not answered yet; a handler accepts or denies it.
///
/// A handler that returns without doing either answers 500, as uvicorn does, or 403 when it
/// returns a [`WebSocketException`].
pub struct WebSocket {
    subprotocols: Vec<String>,
    decided: oneshot::Sender<Decision>,
    handed_over: oneshot::Receiver<Handle>,
}

impl WebSocket {
    /// The subprotocols the client asked for in `Sec-WebSocket-Protocol`, in its order.
    #[must_use]
    pub fn requested_subprotocols(&self) -> &[String] {
        &self.subprotocols
    }

    /// Accepts the handshake, without a subprotocol or headers of the app's own.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the connection was upgraded.
    pub async fn accept(self) -> Result<WebSocketConnection, WebSocketDisconnect> {
        self.accept_with(WebSocketAccept::new()).await
    }

    /// Accepts the handshake with the subprotocol and headers `accept` gives.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the
    /// connection was upgraded, or when `accept` picks a subprotocol the client did not ask
    /// for, which answers the handshake with 500 instead.
    pub async fn accept_with(
        self,
        accept: WebSocketAccept,
    ) -> Result<WebSocketConnection, WebSocketDisconnect> {
        if let Some(subprotocol) = accept.subprotocol()
            && !self
                .subprotocols
                .iter()
                .any(|requested| requested.as_bytes() == subprotocol.as_bytes())
        {
            tracing::error!(
                ?subprotocol,
                "a WebSocket handler accepted with a subprotocol the client did not ask for"
            );
            let _ = self.decided.send(Decision::Deny(internal_server_error()));
            return Err(WebSocketDisconnect::abnormal());
        }
        let _ = self.decided.send(Decision::Accept(accept));
        // the client went away before the connection was upgraded
        let handle = self
            .handed_over
            .await
            .map_err(|_| WebSocketDisconnect::abnormal())?;
        Ok(WebSocketConnection::new(handle))
    }

    /// Answers the handshake with `response`, like raising `HTTPException` before accepting.
    pub fn deny(self, response: Response) {
        let _ = self.decided.send(Decision::Deny(response));
    }
}

impl fmt::Debug for WebSocket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebSocket")
            .field("requested_subprotocols", &self.subprotocols)
            .finish_non_exhaustive()
    }
}

/// An accepted WebSocket.
///
/// Every call after the connection has closed answers the [`WebSocketDisconnect`] it closed with.
/// What the handler leaves open is closed with 1000 when it returns, or with the code of the
/// [`WebSocketException`] it returns. The server reads, pings and times the client on its own,
/// holding at most one message the handler has not received yet, within the route's
/// [`WebSocketLimits`](crate::WebSocketLimits).
///
/// [`into_split`](Self::into_split) parts it into a sender and a receiver, to send from one
/// task while another receives.
pub struct WebSocketConnection {
    sender: WebSocketSender,
    receiver: WebSocketReceiver,
}

impl WebSocketConnection {
    fn new(handle: Handle) -> Self {
        let (sender, receiver) = WebSocketSender::split(handle);
        Self { sender, receiver }
    }

    /// Parts the connection into the half that sends and the half that receives, each of which can be moved to a task of its own.
    ///
    /// The connection stays open until the handler has returned and both halves are dropped.
    /// Once the receiver is dropped, a message from the client closes the connection with 1011,
    /// since nothing would take it. The receiver must be read or dropped: while a message it
    /// has not taken waits, the server reads nothing more from the client, so it neither pings
    /// it nor sees it leave, until the
    /// [unread timeout](crate::WebSocketLimits::with_unread_timeout) closes the connection.
    #[must_use]
    pub fn into_split(self) -> (WebSocketSender, WebSocketReceiver) {
        (self.sender, self.receiver)
    }

    /// The next message from the client.
    ///
    /// Dropping the call before it answers, as `select!` does, loses no message.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed.
    pub async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        self.receiver.receive().await
    }

    /// The next message from the client, which must be text.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A binary message
    /// closes it with 1003, where Starlette would fail on it.
    pub async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        self.receiver.receive_text().await
    }

    /// The next message from the client, which must be binary.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A text message
    /// closes it with 1003.
    pub async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        self.receiver.receive_bytes().await
    }

    /// The next message from the client, a text message holding JSON of `T`.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A message that is
    /// not JSON of `T`, or has an object that repeats a key, closes it with 1007.
    pub async fn receive_json<T: DeserializeOwned>(&mut self) -> Result<T, WebSocketDisconnect> {
        self.receiver.receive_json().await
    }

    /// The text messages from the client, ending when the connection closes, like Starlette's `iter_text`.
    ///
    /// A binary message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_text(&mut self) -> impl Stream<Item = String> + Send + Unpin + '_ {
        self.receiver.iter_text()
    }

    /// The binary messages from the client, ending when the connection closes, like Starlette's `iter_bytes`.
    ///
    /// A text message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_bytes(&mut self) -> impl Stream<Item = Bytes> + Send + Unpin + '_ {
        self.receiver.iter_bytes()
    }

    /// The messages from the client read as JSON of `T`, ending when the connection closes, like Starlette's `iter_json`.
    ///
    /// A message that is not JSON of `T`, or has an object that repeats a key, closes the
    /// connection with 1007, and a binary one with 1003, either of which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_json<'connection, T: DeserializeOwned + Send + 'connection>(
        &'connection mut self,
    ) -> impl Stream<Item = T> + Send + Unpin + 'connection {
        self.receiver.iter_json()
    }

    /// Sends a message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed, or with 1006 when the
    /// client does not take the message within the
    /// [ping timeout](crate::WebSocketLimits::with_ping_timeout).
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        self.sender.send(message).await
    }

    /// Sends a text message to the client.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), WebSocketDisconnect> {
        self.sender.send_text(text).await
    }

    /// Sends a binary message to the client.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub async fn send_bytes(&mut self, bytes: impl Into<Bytes>) -> Result<(), WebSocketDisconnect> {
        self.sender.send_bytes(bytes).await
    }

    /// Sends `value` to the client as a JSON text message.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send), or after closing the connection with 1011 when `value` does
    /// not serialize.
    pub async fn send_json(&mut self, value: &impl Serialize) -> Result<(), WebSocketDisconnect> {
        self.sender.send_json(value).await
    }

    /// Closes the connection with `code` and `reason`, answering how it ended, which is how it had already ended if it had.
    ///
    /// A reason longer than a close frame holds is cut to fit.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        self.sender.close(code, reason).await
    }
}

impl fmt::Debug for WebSocketConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebSocketConnection")
            .finish_non_exhaustive()
    }
}
