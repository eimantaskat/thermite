use std::future::Future;
use std::time::Duration;

use super::panic::run_catching_panics;
use super::slots::Slot;
use crate::background::TaskQueue;

// a response's background tasks, holding one of the places its connection has for them
pub(super) struct ResponseTasks {
    tasks: TaskQueue,
    slot: Slot,
    timeout: Option<Duration>,
}

impl ResponseTasks {
    // a response without tasks gives its place back at once
    pub(super) fn new(
        tasks: Option<TaskQueue>,
        slot: Slot,
        timeout: Option<Duration>,
    ) -> Option<Self> {
        tasks.map(|tasks| Self {
            tasks,
            slot,
            timeout,
        })
    }

    pub(super) async fn run(self) {
        let Self {
            tasks,
            slot: _slot,
            timeout,
        } = self;
        within_timeout(run_catching_panics(tasks), timeout).await;
    }
}

pub(super) async fn within_timeout(running: impl Future<Output = ()>, timeout: Option<Duration>) {
    let Some(timeout) = timeout else {
        return running.await;
    };
    if tokio::time::timeout(timeout, running).await.is_err() {
        tracing::warn!(
            ?timeout,
            "a response's background tasks ran past the background task timeout, dropping the rest"
        );
    }
}
