mod handler;

use bytes::Bytes;
use http::HeaderValue;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thermite_core::{CloseCode, Message, WebSocketDisconnect};

use crate::response::IntoResponse;

pub(crate) use handler::WebSocketEndpoint;
pub use handler::{WebSocketHandler, WebSocketOutput};

/// What a WebSocket handler takes first: a handshake to accept or deny.
///
/// A handler that returns without doing either answers 500, as uvicorn does.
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

    /// Accepts the handshake, without a subprotocol.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] with 1006 when the client went away before the connection was upgraded.
    pub async fn accept(self) -> Result<WebSocketConnection, WebSocketDisconnect> {
        self.0.accept().await.map(WebSocketConnection)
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
        self.0
            .accept_subprotocol(subprotocol)
            .await
            .map(WebSocketConnection)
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
/// closed with 1000 when it returns.
#[derive(Debug)]
pub struct WebSocketConnection(thermite_core::WebSocketConnection);

impl WebSocketConnection {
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
        let text = self.0.receive_text().await?;
        match serde_json::from_str(&text) {
            Ok(value) => Ok(value),
            Err(error) => Err(self
                .0
                .close(CloseCode::INVALID_DATA, &error.to_string())
                .await),
        }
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
        match serde_json::to_string(value) {
            Ok(text) => self.0.send_text(text).await,
            Err(error) => {
                tracing::error!(%error, "a WebSocket message could not be written as JSON");
                Err(self.0.close(CloseCode::INTERNAL_ERROR, "").await)
            }
        }
    }

    /// Closes the connection with `code` and `reason`, answering how it ended, which is how it had already ended if it had.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        self.0.close(code, reason).await
    }
}
