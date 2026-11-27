use std::future::pending;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// how many of something may run at once, such as connections, if any limit
#[derive(Debug, Clone)]
pub(super) struct Slots(Option<Arc<Semaphore>>);

// a place among those running, given back when dropped
#[derive(Debug)]
pub(super) struct Slot {
    _permit: Option<OwnedSemaphorePermit>,
}

impl Slots {
    // the limit is checked against Semaphore::MAX_PERMITS before, since Semaphore::new panics past it
    pub(super) fn new(limit: Option<usize>) -> Self {
        Self(limit.map(|limit| Arc::new(Semaphore::new(limit))))
    }

    pub(super) async fn acquire(&self) -> Slot {
        let Some(semaphore) = &self.0 else {
            return Slot { _permit: None };
        };
        match Arc::clone(semaphore).acquire_owned().await {
            Ok(permit) => Slot {
                _permit: Some(permit),
            },
            // a semaphore fails only once closed, which this one never is
            Err(_) => pending().await,
        }
    }
}
