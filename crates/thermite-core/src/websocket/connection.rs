use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use http::HeaderValue;
use tokio::sync::{mpsc, oneshot};

use super::driver::{Command, Handle};
use super::handshake::{AcceptKey, accepted, requested_subprotocols};
use super::limits::WebSocketLimits;
use super::session::{Decision, Session, attach_session};
use super::{CloseCode, Message, WebSocketDisconnect};
use crate::arguments::Arguments;
use crate::background::Task;
use crate::handler::{Request, Response};
use crate::response::internal_server_error;

/// What a WebSocket route of a [`Router`](crate::Router) calls, with the handshake, its validated [`Arguments`] and the unanswered [`WebSocket`].
///
/// A closure from all three to a future is one.
pub trait WebSocketHandler: Send + Sync + 'static {
    /// Handles the WebSocket: accepts or denies it, then talks on it until done.
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> impl Future<Output = ()> + Send;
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
    ) -> impl Future<Output = ()> + Send {
        self(request, arguments, socket)
    }
}

// WebSocketHandler returns impl Future, which rules out dyn WebSocketHandler, so storage goes through this
pub(crate) trait BoxedWebSocketHandler: Send + Sync + 'static {
    fn call_boxed(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

impl<Handler: WebSocketHandler> BoxedWebSocketHandler for Handler {
    fn call_boxed(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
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
    let mut running: Task =
        Box::pin(async move { handler.call_boxed(request, arguments, socket).await });
    let decided = tokio::select! {
        biased;
        decided = &mut decision => Some(decided),
        () = &mut running => None,
    };
    match decided {
        Some(Ok(Decision::Accept { subprotocol })) => {
            let mut response = accepted(key, subprotocol);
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
        Some(Ok(Decision::Deny(response))) => {
            running.await;
            response
        }
        Some(Err(_)) => {
            tracing::error!("a WebSocket handler dropped its socket before deciding the handshake");
            running.await;
            internal_server_error()
        }
        None => {
            if let Ok(Decision::Deny(response)) = decision.try_recv() {
                return response;
            }
            // like uvicorn, when the app returns without accepting
            tracing::error!("a WebSocket handler returned without deciding the handshake");
            internal_server_error()
        }
    }
}

/// A WebSocket whose handshake is not answered yet; a handler accepts or denies it.
///
/// A handler that returns without doing either answers 500, as uvicorn does.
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

    /// Accepts the handshake, without a subprotocol.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the connection was upgraded.
    pub async fn accept(self) -> Result<WebSocketConnection, WebSocketDisconnect> {
        self.accept_with(None).await
    }

    /// Accepts the handshake with `subprotocol`, which as in Starlette is not checked against those requested.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the connection was upgraded.
    pub async fn accept_subprotocol(
        self,
        subprotocol: HeaderValue,
    ) -> Result<WebSocketConnection, WebSocketDisconnect> {
        self.accept_with(Some(subprotocol)).await
    }

    async fn accept_with(
        self,
        subprotocol: Option<HeaderValue>,
    ) -> Result<WebSocketConnection, WebSocketDisconnect> {
        let _ = self.decided.send(Decision::Accept { subprotocol });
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
/// What the handler leaves open is closed with 1000 when it returns. The server reads, pings and
/// times the client on its own, holding at most one message the handler has not received yet,
/// within the route's [`WebSocketLimits`](crate::WebSocketLimits).
pub struct WebSocketConnection {
    commands: mpsc::Sender<Command>,
    messages: mpsc::Receiver<Message>,
    closed: Arc<OnceLock<WebSocketDisconnect>>,
}

impl WebSocketConnection {
    fn new(handle: Handle) -> Self {
        Self {
            commands: handle.commands,
            messages: handle.messages,
            closed: handle.closed,
        }
    }

    /// The next message from the client.
    ///
    /// Dropping the call before it answers, as `select!` does, loses no message.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed.
    pub async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        match self.messages.recv().await {
            Some(message) => Ok(message),
            None => Err(self.disconnect()),
        }
    }

    /// The next message from the client, which must be text.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A binary message
    /// closes it with 1003, where Starlette would fail on it.
    pub async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        match self.receive().await? {
            Message::Text(text) => Ok(text),
            Message::Binary(_) => Err(self
                .close(CloseCode::UNSUPPORTED_DATA, "expected a text message")
                .await),
        }
    }

    /// The next message from the client, which must be binary.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A text message
    /// closes it with 1003.
    pub async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        match self.receive().await? {
            Message::Binary(bytes) => Ok(bytes),
            Message::Text(_) => Err(self
                .close(CloseCode::UNSUPPORTED_DATA, "expected a binary message")
                .await),
        }
    }

    /// Sends a message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed, or with 1006 when the
    /// client does not take the message within the
    /// [ping timeout](crate::WebSocketLimits::with_ping_timeout).
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        let (reply, sent) = oneshot::channel();
        if self
            .commands
            .send(Command::Send(message, reply))
            .await
            .is_err()
        {
            return Err(self.disconnect());
        }
        sent.await.unwrap_or_else(|_| Err(self.disconnect()))
    }

    /// Sends a text message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), WebSocketDisconnect> {
        self.send(Message::Text(text.into())).await
    }

    /// Sends a binary message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_bytes(&mut self, bytes: impl Into<Bytes>) -> Result<(), WebSocketDisconnect> {
        self.send(Message::Binary(bytes.into())).await
    }

    /// Closes the connection with `code` and `reason`, answering how it closed.
    ///
    /// A reason longer than a close frame holds is cut to fit.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        let (reply, closed) = oneshot::channel();
        if self
            .commands
            .send(Command::Close(code, reason.to_owned(), reply))
            .await
            .is_err()
        {
            return self.disconnect();
        }
        closed.await.unwrap_or_else(|_| self.disconnect())
    }

    // how the server's end recorded the close, or a lost connection if it went away first
    fn disconnect(&self) -> WebSocketDisconnect {
        self.closed
            .get()
            .cloned()
            .unwrap_or_else(WebSocketDisconnect::abnormal)
    }
}

impl fmt::Debug for WebSocketConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebSocketConnection")
            .finish_non_exhaustive()
    }
}
