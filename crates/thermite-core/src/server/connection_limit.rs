use std::future::pending;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// how many connections may be served at once, if any limit
#[derive(Debug)]
pub(super) struct ConnectionLimit(Option<Arc<Semaphore>>);

// a place among the connections served, given back when dropped
#[derive(Debug)]
pub(super) struct ConnectionSlot {
    _permit: Option<OwnedSemaphorePermit>,
}

impl ConnectionLimit {
    // the limit is checked against Semaphore::MAX_PERMITS before, since Semaphore::new panics past it
    pub(super) fn new(limit: Option<usize>) -> Self {
        Self(limit.map(|limit| Arc::new(Semaphore::new(limit))))
    }

    pub(super) async fn acquire(&self) -> ConnectionSlot {
        let Some(semaphore) = &self.0 else {
            return ConnectionSlot { _permit: None };
        };
        match Arc::clone(semaphore).acquire_owned().await {
            Ok(permit) => ConnectionSlot {
                _permit: Some(permit),
            },
            // a semaphore fails only once closed, which this one never is
            Err(_) => pending().await,
        }
    }
}
