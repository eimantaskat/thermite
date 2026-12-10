use bytes::Bytes;
use http::header::{CONNECTION, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE};
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thermite_core::{
    CloseCode, InProcessWebSocket, Message, WebSocketDisconnect, WebSocketHandshake,
};

use super::test_request::{TestRequest, TestRequestError};
use super::test_response::TestResponse;

// the sample key of RFC 6455, since Starlette's `testserver==` is not 16 bytes of base64
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// Why a test WebSocket did not connect.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TestWebSocketError {
    /// The handshake request is invalid.
    #[error(transparent)]
    Request(#[from] TestRequestError),
    /// The app denied the handshake with this response, like Starlette's `WebSocketDenialResponse`.
    #[error("the handshake was answered with {}", .0.status())]
    Denied(Box<TestResponse>),
}

/// A WebSocket handshake being built by a [`TestClient`](crate::TestClient), sent with [`connect`](Self::connect).
///
/// It carries the client's cookies, and a redirect answering it is not followed.
#[derive(Debug)]
pub struct TestWebSocketRequest<'client> {
    request: TestRequest<'client>,
}

impl<'client> TestWebSocketRequest<'client> {
    pub(super) fn new(request: TestRequest<'client>) -> Self {
        Self { request }
    }

    /// Adds a header; one the client sends for the handshake is replaced.
    #[must_use]
    pub fn header<Name, Value>(mut self, name: Name, value: Value) -> Self
    where
        HeaderName: TryFrom<Name>,
        <HeaderName as TryFrom<Name>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<Value>,
        <HeaderValue as TryFrom<Value>>::Error: Into<http::Error>,
    {
        self.request = self.request.header(name, value);
        self
    }

    /// Sends the handshake.
    ///
    /// # Errors
    ///
    /// Returns [`TestWebSocketError::Denied`] when the app denies it, or
    /// [`TestWebSocketError::Request`] when the request is invalid.
    pub async fn connect(self) -> Result<TestWebSocket, TestWebSocketError> {
        let client = self.request.client();
        let (mut request, url) = self.request.build()?;
        let uri = request.uri().clone();
        let headers = request.headers_mut();
        for (name, value) in [
            (CONNECTION, "upgrade"),
            (UPGRADE, "websocket"),
            (SEC_WEBSOCKET_VERSION, "13"),
            (SEC_WEBSOCKET_KEY, KEY),
        ] {
            headers
                .entry(name)
                .or_insert(HeaderValue::from_static(value));
        }
        match client.server.connect(request).await {
            WebSocketHandshake::Accepted(socket) => {
                client.store_cookies(&url, socket.headers());
                Ok(TestWebSocket(socket))
            }
            WebSocketHandshake::Denied(response) => {
                client.store_cookies(&url, response.headers());
                let (head, body) = response.into_parts();
                let body = body.into_bytes().await.map_err(TestRequestError::from)?;
                Err(TestWebSocketError::Denied(Box::new(TestResponse::new(
                    head, body, uri,
                ))))
            }
        }
    }
}

/// The client's end of a WebSocket the app accepted in a test.
///
/// A panic in the handler fails the test here, unless the client catches panics.
#[derive(Debug)]
pub struct TestWebSocket(InProcessWebSocket);

impl TestWebSocket {
    /// The headers of the 101 that accepted the handshake.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        self.0.headers()
    }

    /// The next message from the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the app has closed the connection.
    pub async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        self.0.receive().await
    }

    /// The next message from the app, which must be text.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed, or with 1003 for a binary message.
    pub async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        self.0.receive_text().await
    }

    /// The next message from the app, which must be binary.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed, or with 1003 for a text message.
    pub async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        self.0.receive_bytes().await
    }

    /// The next message from the app, a text message holding JSON of `T`.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed; a message that is not
    /// JSON of `T` closes it with 1007.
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

    /// Sends a message to the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        self.0.send(message).await
    }

    /// Sends a text message to the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), WebSocketDisconnect> {
        self.0.send(Message::Text(text.into())).await
    }

    /// Sends a binary message to the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send_bytes(&mut self, bytes: impl Into<Bytes>) -> Result<(), WebSocketDisconnect> {
        self.0.send(Message::Binary(bytes.into())).await
    }

    /// Sends `value` to the app as a JSON text message.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed, or after closing it
    /// with 1011 when `value` does not serialize, as [`WebSocketConnection`](crate::WebSocketConnection) does.
    pub async fn send_json(&mut self, value: &impl Serialize) -> Result<(), WebSocketDisconnect> {
        match serde_json::to_string(value) {
            Ok(text) => self.send_text(text).await,
            Err(error) => {
                tracing::error!(%error, "a WebSocket message could not be written as JSON");
                Err(self.0.close(CloseCode::INTERNAL_ERROR, "").await)
            }
        }
    }

    /// Closes the connection and waits for the app's handler to finish, answering how the connection closed.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        self.0.close(code, reason).await
    }
}
