use std::future::Future;
use std::sync::{Arc, PoisonError};

use http::{HeaderValue, StatusCode};
use tokio::sync::oneshot;

use super::CloseCode;
use super::driver::{Driver, Handle};
use super::limits::WebSocketLimits;
use super::socket::{Io, Socket};
use crate::background::Task;
use crate::handler::Response;
use crate::shutdown::Shutdown;

pub(crate) enum Decision {
    Accept { subprotocol: Option<HeaderValue> },
    Deny(Response),
}

// the rest of a handler that accepted, carried by its 101 to whoever upgrades the connection
pub(crate) struct Session {
    pub(super) handler: Task,
    pub(super) hand_over: oneshot::Sender<Handle>,
    pub(super) limits: WebSocketLimits,
}

// response extensions are Clone, which a session cannot be
#[derive(Clone)]
struct PendingSession(Arc<std::sync::Mutex<Option<Session>>>);

pub(crate) fn attach_session(response: &mut Response, session: Session) {
    response
        .extensions_mut()
        .insert(PendingSession(Arc::new(std::sync::Mutex::new(Some(
            session,
        )))));
}

pub(crate) fn take_session(response: &mut Response) -> Option<Session> {
    let pending = response.extensions_mut().remove::<PendingSession>()?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return None;
    }
    pending
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

impl Session {
    // hands the upgraded connection to the handler, which runs as run_handler says, answering the code to close with
    pub(crate) async fn run<Running: Future<Output = CloseCode>>(
        self,
        io: Box<dyn Io>,
        shutdown: Shutdown,
        run_handler: impl FnOnce(Task) -> Running,
    ) {
        let socket = Socket::server(io, self.limits.message_size_limit()).await;
        let (driver, handle) = Driver::new(socket, shutdown, &self.limits);
        let _ = self.hand_over.send(handle);
        driver.run(run_handler(self.handler)).await;
    }
}
