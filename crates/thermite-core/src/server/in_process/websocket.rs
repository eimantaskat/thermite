use std::fmt;
use std::panic::resume_unwind;

use bytes::Bytes;
use futures_util::FutureExt;
use http::HeaderMap;
use tokio::task::{JoinError, JoinHandle};
use tracing::{Instrument, Span};

use super::super::panic::{run_catching_panics, run_session_catching_panics};
use super::frame_like_hyper;
use super::{InProcessServer, Panics};
use crate::background::{run_in_order, take_background_tasks};
use crate::handler::{Request, RequestHandler, Response};
use crate::shutdown::Shutdown;
use crate::websocket::{
    CLOSE_TIMEOUT, CloseCode, Message, Socket, WebSocketDisconnect, take_session,
};

// enough for the frames of one message to pass without the two ends waiting on each other often
const PIPE_CAPACITY: usize = 64 * 1024;

/// How the app answered a WebSocket handshake.
#[derive(Debug)]
pub enum WebSocketHandshake {
    /// The app accepted it, giving the client's end of the connection.
    Accepted(InProcessWebSocket),
    /// The app denied it with this response, as a 403 or an `HttpError` raised before accepting.
    Denied(Response),
}

impl<Handler: RequestHandler> InProcessServer<Handler> {
    /// Sends a WebSocket handshake, over an in-memory pipe on which both ends speak the protocol as on the wire.
    pub async fn connect(&self, request: Request) -> WebSocketHandshake {
        let (mut response, span) = self.call(request).await;
        let Some(session) = take_session(&mut response) else {
            return WebSocketHandshake::Denied(self.finish(response, false, span).await);
        };
        let (server_end, client_end) = tokio::io::duplex(PIPE_CAPACITY);
        let panics = self.panics;
        let running = tokio::spawn(
            session
                .run(
                    Box::new(server_end),
                    Shutdown::default(),
                    move |handler| async move {
                        match panics {
                            Panics::Reach => handler.await,
                            Panics::Answer500 => run_session_catching_panics(handler).await,
                        }
                    },
                )
                .instrument(span),
        );
        let socket = Socket::client(Box::new(client_end)).await;
        WebSocketHandshake::Accepted(InProcessWebSocket {
            headers: response.headers().clone(),
            socket: Box::new(socket),
            running: Some(running),
        })
    }

    async fn finish(&self, mut response: Response, head: bool, span: Span) -> Response {
        frame_like_hyper(&mut response, head);
        // the server runs them after the response is sent, which here is before the response is returned
        if let Some(tasks) = take_background_tasks(&mut response) {
            match self.panics {
                Panics::Reach => run_in_order(tasks).instrument(span).await,
                Panics::Answer500 => run_catching_panics(tasks).instrument(span).await,
            }
        }
        response
    }
}

/// The client's end of a WebSocket the app accepted in process.
///
/// A call that finds the connection lost because the handler panicked raises that panic in the test.
pub struct InProcessWebSocket {
    headers: HeaderMap,
    socket: Box<Socket>,
    running: Option<JoinHandle<()>>,
}

impl InProcessWebSocket {
    /// The headers of the 101 that accepted the handshake.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The next message from the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the app has closed the connection.
    pub async fn receive(&mut self) -> Result<Message, WebSocketDisconnect> {
        let received = self.socket.receive().await;
        self.reach_panic(&received).await;
        received
    }

    /// The next message from the app, which must be text.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed, or with 1003 for a binary message.
    pub async fn receive_text(&mut self) -> Result<String, WebSocketDisconnect> {
        let received = self.socket.receive_text().await;
        self.reach_panic(&received).await;
        received
    }

    /// The next message from the app, which must be binary.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] once the connection has closed, or with 1003 for a text message.
    pub async fn receive_bytes(&mut self) -> Result<Bytes, WebSocketDisconnect> {
        let received = self.socket.receive_bytes().await;
        self.reach_panic(&received).await;
        received
    }

    /// Sends a message to the app.
    ///
    /// # Errors
    ///
    /// Returns a [`WebSocketDisconnect`] when the connection has closed.
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketDisconnect> {
        let sent = self.socket.send(message).await;
        self.reach_panic(&sent).await;
        sent
    }

    /// Closes the connection and waits for the app's handler to finish, raising its panic if it panicked.
    ///
    /// The answer says how the connection closed.
    pub async fn close(&mut self, code: CloseCode, reason: &str) -> WebSocketDisconnect {
        let closed = self.socket.close(code, reason).await;
        if let Some(mut running) = self.running.take() {
            match tokio::time::timeout(CLOSE_TIMEOUT, &mut running).await {
                Ok(finished) => reach(finished),
                Err(_) => self.running = Some(running),
            }
        }
        closed
    }

    // the server's end is dropped without a close frame only when the handler panicked uncaught
    async fn reach_panic<T>(&mut self, outcome: &Result<T, WebSocketDisconnect>) {
        let lost = matches!(outcome, Err(disconnect) if disconnect.code() == CloseCode::ABNORMAL);
        if lost && let Some(running) = self.running.take() {
            reach(running.await);
        }
    }
}

fn reach(finished: Result<(), JoinError>) {
    if let Err(error) = finished
        && error.is_panic()
    {
        resume_unwind(error.into_panic());
    }
}

// a drop cannot wait, so a handler that panics after it is not reached
impl Drop for InProcessWebSocket {
    fn drop(&mut self) {
        if let Some(running) = self.running.take_if(|running| running.is_finished())
            && !std::thread::panicking()
            && let Some(finished) = running.now_or_never()
        {
            reach(finished);
        }
    }
}

impl fmt::Debug for InProcessWebSocket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InProcessWebSocket")
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}
