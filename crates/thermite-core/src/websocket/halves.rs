use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, oneshot, watch};

use super::driver::{Command, Handle};
use super::{CloseCode, Message, WebSocketDisconnect};
use crate::parse::check_unique_keys;

/// The half of a [split](crate::WebSocketConnection::into_split) WebSocket that sends to the client.
///
/// It can be moved to a task of its own, as one that forwards what other clients said.
pub struct WebSocketSender {
    commands: mpsc::Sender<Command>,
    closed: Arc<OnceLock<WebSocketDisconnect>>,
    closing: watch::Receiver<bool>,
}

/// The half of a [split](crate::WebSocketConnection::into_split) WebSocket that receives from the client.
///
/// A message of the wrong kind closes the connection, as it does on the whole connection.
pub struct WebSocketReceiver {
    // a message of the wrong kind closes the connection from this half too
    commands: mpsc::Sender<Command>,
    messages: mpsc::Receiver<Message>,
    closed: Arc<OnceLock<WebSocketDisconnect>>,
    dropped_unread: Arc<AtomicBool>,
}

impl WebSocketSender {
    pub(super) fn split(handle: Handle) -> (Self, WebSocketReceiver) {
        let receiver = WebSocketReceiver {
            commands: handle.commands.clone(),
            messages: handle.messages,
            closed: Arc::clone(&handle.closed),
            dropped_unread: handle.dropped_unread,
        };
        let sender = Self {
            commands: handle.commands,
            closed: handle.closed,
            closing: handle.closing,
        };
        (sender, receiver)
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
            return Err(disconnect(&self.closed));
        }
        sent.await.unwrap_or_else(|_| Err(disconnect(&self.closed)))
    }

    /// Sends a text message to the client.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), WebSocketDisconnect> {
        self.send(Message::Text(text.into())).await
    }

    /// Sends a binary message to the client.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send).
    pub async fn send_bytes(&mut self, bytes: impl Into<Bytes>) -> Result<(), WebSocketDisconnect> {
        self.send(Message::Binary(bytes.into())).await
    }

    /// Sends `value` to the client as a JSON text message.
    ///
    /// # Errors
    ///
    /// As [`send`](Self::send), or after closing the connection with 1011 when `value` does
    /// not serialize.
    pub async fn send_json(&mut self, value: &impl Serialize) -> Result<(), WebSocketDisconnect> {
        match serde_json::to_string(value) {
            Ok(text) => self.send_text(text).await,
            Err(error) => {
                tracing::error!(%error, "a WebSocket message could not be written as JSON");
                Err(self.close(CloseCode::INTERNAL_ERROR, "").await)
            }
        }
    }

    /// Closes the connection with `code` and `reason`, answering how it ended, which is how it had already ended if it had.
    ///
    /// A reason longer than a close frame holds is cut to fit.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        close(&self.commands, &self.closed, code, reason).await
    }

    /// Waits until the connection has closed, however it closed, and answers how.
    ///
    /// A task that only forwards to the client waits on it beside what it forwards, in
    /// `select!`, so it ends when the client leaves rather than at its next send.
    ///
    /// The client is seen to leave only while the connection is read: a receiver held but not
    /// read stops the server reading, so pings stop too, and the close is noticed when a send
    /// fails or the [unread timeout](crate::WebSocketLimits::with_unread_timeout) closes the
    /// connection. Read the receiver, or drop it.
    pub async fn closed(&self) -> WebSocketDisconnect {
        let mut closing = self.closing.clone();
        // the server's end has gone when it errs, which closed the connection too
        let _ = closing.wait_for(|closing| *closing).await;
        disconnect(&self.closed)
    }
}

impl WebSocketReceiver {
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
            None => Err(disconnect(&self.closed)),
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

    /// The next message from the client, a text message holding JSON of `T`.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed. A message that is
    /// not JSON of `T`, or has an object that repeats a key, closes it with 1007.
    pub async fn receive_json<T: DeserializeOwned>(&mut self) -> Result<T, WebSocketDisconnect> {
        let text = self.receive_text().await?;
        let read = check_unique_keys(text.as_bytes()).and_then(|()| serde_json::from_str(&text));
        match read {
            Ok(value) => Ok(value),
            Err(error) => Err(self
                .close(CloseCode::INVALID_DATA, &error.to_string())
                .await),
        }
    }

    /// The text messages from the client, ending when the connection closes, like Starlette's `iter_text`.
    ///
    /// A binary message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_text(&mut self) -> impl Stream<Item = String> + Send + Unpin + '_ {
        stream::unfold(self, |receiver| async move {
            let text = receiver.receive_text().await.ok()?;
            Some((text, receiver))
        })
        .fuse()
        .boxed()
    }

    /// The binary messages from the client, ending when the connection closes, like Starlette's `iter_bytes`.
    ///
    /// A text message closes the connection with 1003, which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_bytes(&mut self) -> impl Stream<Item = Bytes> + Send + Unpin + '_ {
        stream::unfold(self, |receiver| async move {
            let bytes = receiver.receive_bytes().await.ok()?;
            Some((bytes, receiver))
        })
        .fuse()
        .boxed()
    }

    /// The messages from the client read as JSON of `T`, ending when the connection closes, like Starlette's `iter_json`.
    ///
    /// A message that is not JSON of `T`, or has an object that repeats a key, closes the
    /// connection with 1007, and a binary one with 1003, either of which ends the stream.
    /// The stream doesn't say how the connection ended; [`receive`](Self::receive) answers that once it has.
    pub fn iter_json<'receiver, T: DeserializeOwned + Send + 'receiver>(
        &'receiver mut self,
    ) -> impl Stream<Item = T> + Send + Unpin + 'receiver {
        stream::unfold(self, |receiver| async move {
            let value = receiver.receive_json().await.ok()?;
            Some((value, receiver))
        })
        .fuse()
        .boxed()
    }

    async fn close(&self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        close(&self.commands, &self.closed, code, reason).await
    }
}

async fn close(
    commands: &mpsc::Sender<Command>,
    closed: &OnceLock<WebSocketDisconnect>,
    code: CloseCode,
    reason: &str,
) -> WebSocketDisconnect {
    let (reply, closing) = oneshot::channel();
    if commands
        .send(Command::Close(code, reason.to_owned(), reply))
        .await
        .is_err()
    {
        return disconnect(closed);
    }
    closing.await.unwrap_or_else(|_| disconnect(closed))
}

// how the server's end recorded the close, or a lost connection if it went away first
fn disconnect(closed: &OnceLock<WebSocketDisconnect>) -> WebSocketDisconnect {
    closed
        .get()
        .cloned()
        .unwrap_or_else(WebSocketDisconnect::abnormal)
}

// a message read ahead of the handler and never taken closes the connection, as one read after the drop does
impl Drop for WebSocketReceiver {
    fn drop(&mut self) {
        if self.messages.try_recv().is_ok() {
            self.dropped_unread.store(true, Ordering::Relaxed);
        }
    }
}

impl fmt::Debug for WebSocketSender {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebSocketSender")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for WebSocketReceiver {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebSocketReceiver")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::pending;
    use std::time::Duration;

    use futures_util::SinkExt;
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite;
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::super::driver::Driver;
    use super::super::exception::WebSocketException;
    use super::super::limits::WebSocketLimits;
    use super::super::socket::Socket;
    use super::*;
    use crate::shutdown::Shutdown;

    #[tokio::test]
    async fn a_receiver_dropped_with_a_message_it_did_not_take_closes_with_1011() {
        let (server_end, client_end) = tokio::io::duplex(1024);
        let socket = Socket::server(Box::new(server_end), 1024).await;
        let (driver, handle) =
            Driver::new(socket, Shutdown::default(), &WebSocketLimits::default());
        let (_sender, receiver) = WebSocketSender::split(handle);
        let running = tokio::spawn(driver.run(pending::<Result<(), WebSocketException>>()));
        let mut client = WebSocketStream::from_raw_socket(client_end, Role::Client, None).await;

        client
            .send(tungstenite::Message::text("unread"))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while receiver.messages.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(receiver);
        let code = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(Ok(received)) = client.next().await {
                if let tungstenite::Message::Close(Some(frame)) = received {
                    return Some(u16::from(frame.code));
                }
            }
            None
        })
        .await
        .unwrap();

        assert_eq!(code, Some(1011));
        running.abort();
    }
}
