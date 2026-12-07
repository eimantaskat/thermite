use std::future::Future;
use std::sync::{Arc, PoisonError};

use http::StatusCode;
use tokio::sync::oneshot;

use super::accept::WebSocketAccept;
use super::connection::Running;
use super::driver::{Driver, Handle};
use super::exception::WebSocketException;
use super::limits::WebSocketLimits;
use super::socket::{Io, Socket};
use crate::handler::Response;
use crate::shutdown::Shutdown;

pub(crate) enum Decision {
    Accept(WebSocketAccept),
    Deny(Response),
}

// the rest of a handler that accepted, carried by its 101 to whoever upgrades the connection
pub(crate) struct Session {
    pub(super) handler: Running,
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
    // hands the upgraded connection to the handler, which runs as run_handler says, answering the exception to close with if any
    pub(crate) async fn run<Ended: Future<Output = Result<(), WebSocketException>>>(
        self,
        io: Box<dyn Io>,
        shutdown: Shutdown,
        run_handler: impl FnOnce(Running) -> Ended,
    ) {
        let socket = Socket::server(io, self.limits.message_size_limit()).await;
        let (driver, handle) = Driver::new(socket, shutdown, &self.limits);
        let _ = self.hand_over.send(handle);
        driver.run(run_handler(self.handler)).await;
    }
}
