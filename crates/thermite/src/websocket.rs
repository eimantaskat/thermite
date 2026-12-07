mod handler;

use bytes::Bytes;
use futures_util::Stream;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thermite_core::{
    CloseCode, Message, WebSocketAccept, WebSocketDisconnect, WebSocketReceiver, WebSocketSender,
};

use crate::response::IntoResponse;

pub(crate) use handler::WebSocketEndpoint;
pub use handler::{WebSocketHandler, WebSocketOutput};

/// What a WebSocket handler takes first: a handshake to accept or deny.
///
/// A handler that returns without doing either answers 500, as uvicorn does, or an empty 403
/// when it returns a [`WebSocketException`](crate::WebSocketException).
///
/// ```
/// use thermite::{WebSocket, WebSocketDisconnect, websocket};
///
/// #[websocket("/ws")]
/// async fn echo(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
///     let mut connection = socket.accept().await?;
///     loop {
///         let text = connection.receive_text().await?;
///         connection.send_text(format!("Message text was: {text}")).await?;
///     }
/// }
/// ```
#[derive(Debug)]
pub struct WebSocket(thermite_core::WebSocket);

impl WebSocket {
    /// The subprotocols the client asked for in `Sec-WebSocket-Protocol`, in its order.
    #[must_use]
    pub fn requested_subprotocols(&self) -> &[String] {
        self.0.requested_subprotocols()
    }

    /// Accepts the handshake, without a subprotocol or headers of the app's own.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the connection was upgraded.
    pub async fn accept(self) -> Result<WebSocketConnection, WebSocketDisconnect> {
        self.0.accept().await.map(WebSocketConnection)
    }

    /// Accepts the handshake with the subprotocol and headers `accept` gives, like Starlette's `accept(subprotocol, headers)`.
    ///
    /// ```
    /// use thermite::http::HeaderValue;
    /// use thermite::{WebSocket, WebSocketAccept, WebSocketDisconnect, websocket};
    ///
    /// #[websocket("/ws")]
    /// async fn chat(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    ///     let offered = socket.requested_subprotocols().iter().any(|requested| requested == "chat");
    ///     let accept = WebSocketAccept::new();
    ///     let accept = match accept.clone().with_subprotocol(HeaderValue::from_static("chat")) {
    ///         Ok(chat) if offered => chat,
    ///         _ => accept,
    ///     };
    ///     let mut connection = socket.accept_with(accept).await?;
    ///     connection.send_text("welcome").await?;
    ///     Ok(())
    /// }
    /// ```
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
        self.0.accept_with(accept).await.map(WebSocketConnection)
    }

    /// Answers the handshake with `response`, like raising `HTTPException` before accepting.
    ///
    /// A [`StatusCode::FORBIDDEN`](crate::StatusCode::FORBIDDEN) is what uvicorn answers to `close()` before accepting.
    pub fn deny(self, response: impl IntoResponse) {
        self.0.deny(response.into_response());
    }
}

/// An accepted WebSocket.
///
/// Every call after the connection has closed answers the [`WebSocketDisconnect`] it closed
/// with, so `?` ends the handler when the client leaves. What the handler leaves open is
/// closed with 1000 when it returns, or with the code of the
/// [`WebSocketException`](crate::WebSocketException) it returns.
#[derive(Debug)]
pub struct WebSocketConnection(thermite_core::WebSocketConnection);

impl WebSocketConnection {
    /// Parts the connection into the half that sends and the half that receives, each of which can be moved to a task of its own.
    ///
    /// The connection stays open until the handler has returned and both halves are dropped.
    /// Once the receiver is dropped, a message from the client closes the connection with 1011,
    /// since nothing would take it. The receiver must be read or dropped: while a message it
    /// has not taken waits, the server reads nothing more from the client, so it neither pings
    /// it nor sees it leave, until the
    /// [unread timeout](crate::WebSocketLimits::with_unread_timeout) closes the connection.
    ///
    /// ```
    /// use thermite::{WebSocket, WebSocketDisconnect, websocket};
    ///
    /// #[websocket("/ticks")]
    /// async fn ticks(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    ///     let (mut sender, mut receiver) = socket.accept().await?.into_split();
    ///     let sending = tokio::spawn(async move {
    ///         for tick in 0..3 {
    ///             sender.send_text(format!("tick {tick}")).await?;
    ///         }
    ///         Ok::<_, WebSocketDisconnect>(())
    ///     });
    ///     while let Ok(text) = receiver.receive_text().await {
    ///         tracing::info!(%text, "received");
    ///     }
    ///     let _ = sending.await;
    ///     Ok(())
    /// }
    /// ```
    #[must_use]
    pub fn into_split(self) -> (WebSocketSender, WebSocketReceiver) {
        self.0.into_split()
    }

    /// The next message from the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed.
    pub async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        self.0.receive().await
    }

    /// The next message from the client, which must be text.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A binary message
    /// closes it with 1003, where Starlette would fail on it.
    pub async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        self.0.receive_text().await
    }

    /// The next message from the client, which must be binary.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A text message
    /// closes it with 1003.
    pub async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        self.0.receive_bytes().await
    }

    /// The next message from the client, a text message holding JSON of `T`.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A message that is
    /// not JSON of `T` closes it with 1007, where Starlette would fail on it.
    pub async fn receive_json<T: DeserializeOwned>(&mut self) -> Result<T, WebSocketDisconnect> {
        self.0.receive_json().await
    }

    /// The text messages from the client, ending when the connection closes, like Starlette's `iter_text`.
    ///
    /// A binary message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    ///
    /// ```
    /// use futures_util::StreamExt;
    /// use thermite::{WebSocket, WebSocketDisconnect, websocket};
    ///
    /// #[websocket("/ws")]
    /// async fn echo(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    ///     let mut connection = socket.accept().await?;
    ///     let mut received = Vec::new();
    ///     let mut texts = connection.iter_text();
    ///     while let Some(text) = texts.next().await {
    ///         received.push(text);
    ///     }
    ///     tracing::info!(count = received.len(), "the client left");
    ///     Ok(())
    /// }
    /// ```
    pub fn iter_text(&mut self) -> impl Stream<Item = String> + Send + Unpin + '_ {
        self.0.iter_text()
    }

    /// The binary messages from the client, ending when the connection closes, like Starlette's `iter_bytes`.
    ///
    /// A text message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_bytes(&mut self) -> impl Stream<Item = Bytes> + Send + Unpin + '_ {
        self.0.iter_bytes()
    }

    /// The messages from the client read as JSON of `T`, ending when the connection closes, like Starlette's `iter_json`.
    ///
    /// A message that is not JSON of `T` closes the connection with 1007, and a binary one
    /// with 1003, either of which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_json<'connection, T: DeserializeOwned + Send + 'connection>(
        &'connection mut self,
    ) -> impl Stream<Item = T> + Send + Unpin + 'connection {
        self.0.iter_json()
    }

    /// Sends a message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        self.0.send(message).await
    }

    /// Sends a text message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), WebSocketDisconnect> {
        self.0.send_text(text).await
    }

    /// Sends a binary message to the client.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_bytes(&mut self, bytes: impl Into<Bytes>) -> Result<(), WebSocketDisconnect> {
        self.0.send_bytes(bytes).await
    }

    /// Sends `value` to the client as a JSON text message.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed, or after closing it
    /// with 1011 when `value` does not serialize.
    pub async fn send_json(&mut self, value: &impl Serialize) -> Result<(), WebSocketDisconnect> {
        self.0.send_json(value).await
    }

    /// Closes the connection with `code` and `reason`, answering how it ended, which is how it had already ended if it had.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        self.0.close(code, reason).await
    }
}
