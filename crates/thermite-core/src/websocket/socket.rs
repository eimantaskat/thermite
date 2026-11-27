use std::future::pending;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Error};

use super::{CloseCode, Message, WebSocketDisconnect};

pub(crate) const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
// a close frame holds 125 bytes, two of them the code
const REASON_LIMIT: usize = 123;

pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin + 'static {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Io for T {}

// fires once the server starts shutting down; a connection outside a server never sees it
#[derive(Debug, Clone, Default)]
pub(crate) struct Shutdown(Option<watch::Receiver<bool>>);

impl Shutdown {
    pub(crate) fn new(stopping: watch::Receiver<bool>) -> Self {
        Self(Some(stopping))
    }

    pub(crate) async fn requested(&mut self) {
        if let Some(stopping) = &mut self.0
            && stopping.wait_for(|stopping| *stopping).await.is_ok()
        {
            return;
        }
        pending::<()>().await;
    }
}

// what a socket read from the other end
pub(crate) enum Event {
    Message(Message),
    Pong,
    // a ping, which tungstenite answers itself
    Other,
    Closed,
}

// what either end of a connection does with it
pub(crate) struct Socket {
    stream: WebSocketStream<Box<dyn Io>>,
    // set as the close starts, so whoever shares it knows how it ended even if the close is cut short
    closed: Arc<OnceLock<WebSocketDisconnect>>,
}

impl Socket {
    // reads messages of up to `message_size_limit` bytes, in frames no larger
    pub(crate) async fn server(io: Box<dyn Io>, message_size_limit: usize) -> Self {
        let config = WebSocketConfig::default()
            .max_message_size(Some(message_size_limit))
            .max_frame_size(Some(message_size_limit));
        Self::new(io, Role::Server, config).await
    }

    // the test client reads what tungstenite reads by default
    pub(crate) async fn client(io: Box<dyn Io>) -> Self {
        Self::new(io, Role::Client, WebSocketConfig::default()).await
    }

    async fn new(io: Box<dyn Io>, role: Role, config: WebSocketConfig) -> Self {
        Self {
            stream: WebSocketStream::from_raw_socket(io, role, Some(config)).await,
            closed: Arc::new(OnceLock::new()),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.get().is_some()
    }

    pub(crate) fn closed_handle(&self) -> Arc<OnceLock<WebSocketDisconnect>> {
        Arc::clone(&self.closed)
    }

    // how the connection ended, once it has
    pub(crate) fn disconnect(&self) -> WebSocketDisconnect {
        self.closed
            .get()
            .cloned()
            .unwrap_or_else(WebSocketDisconnect::abnormal)
    }

    // reads one message or control frame; dropped before it ends, it loses at most a close's answer
    pub(crate) async fn next(&mut self) -> Event {
        if self.is_closed() {
            return Event::Closed;
        }
        // tungstenite reports an ended stream as an error, after which it would answer None
        let received = self
            .stream
            .next()
            .await
            .unwrap_or(Err(Error::ConnectionClosed));
        match received {
            Ok(tungstenite::Message::Text(text)) => {
                Event::Message(Message::Text(text.as_str().to_owned()))
            }
            Ok(tungstenite::Message::Binary(bytes)) => Event::Message(Message::Binary(bytes)),
            Ok(tungstenite::Message::Pong(_)) => Event::Pong,
            Ok(tungstenite::Message::Close(frame)) => {
                let _ = self.closed.set(match frame {
                    Some(frame) => WebSocketDisconnect::new(
                        CloseCode(frame.code.into()),
                        frame.reason.as_str(),
                    ),
                    None => WebSocketDisconnect::new(CloseCode::NO_STATUS, ""),
                });
                // sends the answer tungstenite queued
                let _ = self.stream.flush().await;
                Event::Closed
            }
            Ok(_) => Event::Other,
            Err(error) => {
                self.fail(&error).await;
                Event::Closed
            }
        }
    }

    pub(crate) async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        loop {
            match self.next().await {
                Event::Message(message) => return Ok(message),
                Event::Pong | Event::Other => {}
                Event::Closed => return Err(self.disconnect()),
            }
        }
    }

    pub(crate) async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        match self.receive().await? {
            Message::Text(text) => Ok(text),
            Message::Binary(_) => Err(self
                .close(CloseCode::UNSUPPORTED_DATA, "expected a text message")
                .await),
        }
    }

    pub(crate) async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        match self.receive().await? {
            Message::Binary(bytes) => Ok(bytes),
            Message::Text(_) => Err(self
                .close(CloseCode::UNSUPPORTED_DATA, "expected a binary message")
                .await),
        }
    }

    pub(crate) async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        let message = match message {
            Message::Text(text) => tungstenite::Message::text(text),
            Message::Binary(bytes) => tungstenite::Message::binary(bytes),
        };
        self.write(message).await
    }

    pub(crate) async fn ping(&mut self) -> Result<(), WebSocketDisconnect> {
        self.write(tungstenite::Message::Ping(Bytes::new())).await
    }

    async fn write(&mut self, message: tungstenite::Message) -> Result<(), WebSocketDisconnect> {
        if let Some(closed) = self.closed.get() {
            return Err(closed.clone());
        }
        if let Err(error) = self.stream.send(message).await {
            return Err(self.fail(&error).await);
        }
        Ok(())
    }

    // answers how the connection ended, which is how it had already ended if it had
    pub(crate) async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        if let Some(closed) = self.closed.get() {
            return closed.clone();
        }
        let reason = &reason[..reason.floor_char_boundary(REASON_LIMIT)];
        let disconnect = WebSocketDisconnect::new(code, reason);
        let _ = self.closed.set(disconnect.clone());
        let frame = match code {
            CloseCode::ABNORMAL => return disconnect,
            CloseCode::NO_STATUS => None,
            code => Some(CloseFrame {
                code: code.0.into(),
                reason: reason.to_owned().into(),
            }),
        };
        let closing = async {
            if self.stream.close(frame).await.is_ok() {
                // what the other end still sends is dropped until it answers the close
                while let Some(Ok(_)) = self.stream.next().await {}
            }
        };
        // an end that stopped reading cannot take the frame, and one that reads may never answer
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, closing).await;
        disconnect
    }

    async fn fail(&mut self, error: &Error) -> WebSocketDisconnect {
        tracing::debug!(%error, "closing a WebSocket that failed");
        let code = match error {
            Error::Capacity(_) => CloseCode::MESSAGE_TOO_BIG,
            Error::Utf8(_) => CloseCode::INVALID_DATA,
            Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => CloseCode::ABNORMAL,
            Error::Protocol(_) => CloseCode::PROTOCOL_ERROR,
            _ => CloseCode::ABNORMAL,
        };
        self.close(code, "").await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_close_frame_without_a_code_reads_as_1005() {
        let (server_end, client_end) = tokio::io::duplex(1024);
        let mut socket = Socket::server(Box::new(server_end), 1024).await;
        let mut client = WebSocketStream::from_raw_socket(client_end, Role::Client, None).await;

        client.close(None).await.unwrap();
        let closed = socket.receive().await.unwrap_err();

        assert_eq!(closed.code(), CloseCode::NO_STATUS);
        assert_eq!(socket.receive().await.unwrap_err(), closed);
    }

    #[tokio::test]
    async fn a_stream_that_ends_without_a_close_frame_reads_as_abnormal() {
        let (server_end, client_end) = tokio::io::duplex(1024);
        let mut socket = Socket::server(Box::new(server_end), 1024).await;

        drop(client_end);
        let ended = socket.receive().await.unwrap_err();

        assert_eq!(ended, WebSocketDisconnect::abnormal());
    }

    #[tokio::test(start_paused = true)]
    async fn closing_gives_up_on_a_peer_that_stopped_reading() {
        let (server_end, _client_end) = tokio::io::duplex(1024);
        let mut socket = Socket::server(Box::new(server_end), 1024).await;
        let message = || Message::Binary(Bytes::from(vec![0; 512]));
        // fills the pipe, which the other end never reads
        while tokio::time::timeout(Duration::from_millis(10), socket.send(message()))
            .await
            .is_ok()
        {}

        let closing =
            tokio::time::timeout(CLOSE_TIMEOUT * 2, socket.close(CloseCode::NORMAL, "")).await;

        assert_eq!(closing.unwrap().code(), CloseCode::NORMAL);
    }
}
