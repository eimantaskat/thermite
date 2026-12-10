use std::collections::VecDeque;
use std::mem;
use std::sync::{Arc, Mutex, PoisonError};

use super::carrier::Carrier;
use super::{BackgroundTasks, State, Task};
use crate::handler::Response;

// the tasks to run once a response's list is done; shared, since extensions are cloned with the response
#[derive(Clone)]
pub(super) struct FinalTasks(Arc<Mutex<Vec<Task>>>);

impl FinalTasks {
    pub(super) fn new(task: Task) -> Self {
        Self(Arc::new(Mutex::new(vec![task])))
    }

    pub(super) fn push(&self, task: Task) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(task);
    }

    fn take(&self) -> Vec<Task> {
        mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

// a response's tasks, taken to run one at a time and then its final tasks; dropping it, run or not, finishes the list
pub(crate) struct TaskQueue {
    tasks: Option<BackgroundTasks>,
    finals: VecDeque<Task>,
}

impl TaskQueue {
    pub(super) fn next(&mut self) -> Option<Task> {
        if let Some(tasks) = &self.tasks {
            let mut shared = tasks.shared();
            if let State::Running(queued) = &mut shared.state
                && let Some(task) = queued.pop_front()
            {
                return Some(task);
            }
            // empty, so nothing is left to drop under the lock
            shared.state = State::Finished;
            drop(shared);
            self.tasks = None;
        }
        self.finals.pop_front()
    }
}

impl Drop for TaskQueue {
    fn drop(&mut self) {
        if let Some(tasks) = &self.tasks {
            let unrun = mem::replace(&mut tasks.shared().state, State::Finished);
            // dropped once the lock is released, as a task's own drop may add to the list
            drop(unrun);
        }
    }
}

// None for a response with nothing to run, whose list is then finished at once
pub(crate) fn take_background_tasks(response: &mut Response) -> Option<TaskQueue> {
    let tasks = response
        .extensions_mut()
        .remove::<Carrier>()
        .and_then(|carrier| start(carrier.tasks()));
    let finals: VecDeque<Task> = response
        .extensions_mut()
        .remove::<FinalTasks>()
        .map(|finals| finals.take().into())
        .unwrap_or_default();
    (tasks.is_some() || !finals.is_empty()).then_some(TaskQueue { tasks, finals })
}

// the list running, or None when it has nothing to run or was already taken
fn start(tasks: &BackgroundTasks) -> Option<BackgroundTasks> {
    let mut shared = tasks.shared();
    let State::Collecting(collected) = &mut shared.state else {
        return None;
    };
    let collected = mem::take(collected);
    if collected.is_empty() {
        shared.state = State::Finished;
        return None;
    }
    shared.state = State::Running(collected.into());
    Some(tasks.clone())
}

// one after another, so a panic skips the tasks after it, as in Starlette
pub(crate) async fn run_in_order(mut tasks: TaskQueue) {
    while let Some(task) = tasks.next() {
        task.await;
    }
}
