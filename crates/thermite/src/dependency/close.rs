use std::future::{Future, poll_fn};
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::{Pin, pin};
use std::task::Poll;

use thermite_core::{Request, Response};
use tokio::runtime::Handle;

use super::{Closes, Dependency, DependencyCache, Outcome, Slot};
use crate::response::{IntoResponse, own_status, send_file};

type Closing = Pin<Box<dyn Future<Output = Result<(), Response>> + Send>>;

// a resolved dependency waiting to close, holding the slot its value is cached in
pub(super) struct Close {
    closes: Closes,
    close: Box<dyn FnOnce(Outcome) -> Closing + Send>,
}

impl Close {
    // taking the value out of the slot leaves close the last owner once the handler's copies are gone
    pub(super) fn new<T: Dependency>(slot: Slot<T>) -> Self {
        Self {
            closes: T::CLOSES,
            close: Box::new(move |outcome| {
                Box::pin(async move {
                    // a slot is filled before its close is added, and only that close empties it
                    let value = slot.lock().await.take();
                    match value {
                        Some(value) => T::close(value, outcome)
                            .await
                            .map_err(IntoResponse::into_response),
                        None => Ok(()),
                    }
                })
            }),
        }
    }
}

// what is left to close, the next one last; whatever is still here when dropped closes failed on a task of its own
pub(super) struct Pending {
    closes: Vec<Close>,
    // false for what a drop already handed to a task, which a runtime shutting down drops at once
    respawn: bool,
}

impl Pending {
    // FastAPI's order: those closing before the response first, then the rest, each the last resolved first
    pub(super) fn in_closing_order(mut resolved: Vec<Close>) -> Self {
        resolved.sort_by_key(|close| close.closes == Closes::BeforeResponse);
        Self {
            closes: resolved,
            respawn: true,
        }
    }

    fn next(&mut self) -> Option<Close> {
        self.closes.pop()
    }

    fn next_closes_before_response(&self) -> bool {
        self.closes
            .last()
            .is_some_and(|close| close.closes == Closes::BeforeResponse)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.closes.is_empty() || !self.respawn {
            return;
        }
        if let Ok(runtime) = Handle::try_current() {
            let left = Self {
                closes: mem::take(&mut self.closes),
                respawn: false,
            };
            runtime.spawn(close_logging(left, Outcome::Failed));
        }
    }
}

fn take_pending(request: &Request) -> Option<Pending> {
    request
        .extensions()
        .get::<DependencyCache>()
        .map(DependencyCache::take_closes)
}

// closes what must close before the response, and returns the rest to run once it is sent
pub(crate) async fn close_before_response(
    request: &Request,
    mut response: Response,
    mut outcome: Outcome,
) -> (
    Response,
    Outcome,
    Option<impl Future<Output = ()> + Send + 'static>,
) {
    let Some(mut pending) = take_pending(request) else {
        return (response, outcome, None);
    };
    while outcome == Outcome::Failed || pending.next_closes_before_response() {
        let Some(close) = pending.next() else { break };
        if let Err(rejection) = (close.close)(outcome).await {
            response = send_file(request, own_status(rejection)).await;
            outcome = Outcome::Failed;
        }
    }
    let after_response =
        (!pending.closes.is_empty()).then(|| close_logging(pending, Outcome::Succeeded));
    (response, outcome, after_response)
}

// where no response can carry a failure: a WebSocket session, after a panic, or once the response is sent
pub(crate) async fn close_all(request: &Request, outcome: Outcome) {
    if let Some(pending) = take_pending(request) {
        close_logging(pending, outcome).await;
    }
}

async fn close_logging(mut pending: Pending, mut outcome: Outcome) {
    while let Some(close) = pending.next() {
        if let Err(rejection) = (close.close)(outcome).await {
            tracing::error!(
                status = rejection.status().as_u16(),
                "a dependency failed to close with nothing left to answer"
            );
            outcome = Outcome::Failed;
        }
    }
}

// a panic still closes the dependencies, failed, then goes on to the server, which answers 500
pub(crate) async fn closing_on_panic<Output>(
    request: &Request,
    answered: impl Future<Output = Output>,
) -> Output {
    if request.extensions().get::<DependencyCache>().is_none() {
        return answered.await;
    }
    let caught = {
        // dropped before closing, so the handler's copies are gone by then, as after a handler that returns
        let mut answered = pin!(answered);
        poll_fn(
            |cx| match catch_unwind(AssertUnwindSafe(|| answered.as_mut().poll(cx))) {
                Ok(poll) => poll.map(Ok),
                Err(payload) => Poll::Ready(Err(payload)),
            },
        )
        .await
    };
    match caught {
        Ok(output) => output,
        Err(payload) => {
            close_all(request, Outcome::Failed).await;
            resume_unwind(payload)
        }
    }
}
