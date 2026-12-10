mod carrier;
mod queue;

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use carrier::Carrier;
use queue::FinalTasks;
pub(crate) use queue::{TaskQueue, run_in_order, take_background_tasks};

use crate::handler::{Request, Response};

pub(crate) type Task = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Tasks run after the response is sent, like FastAPI's `BackgroundTasks`.
///
/// Clones share one list, so a task added through any clone runs with the response it is
/// [attached](attach_background_tasks) to. A task added while the response's tasks are running,
/// such as by one of them, runs after them. Once they have all run, or the server has given up
/// on them, or the request or response carrying the list was dropped without its tasks being
/// taken, as when the handler failed, adding one fails with [`BackgroundTasksFinished`].
#[derive(Clone, Default)]
pub struct BackgroundTasks(Arc<Mutex<Shared>>);

#[derive(Default)]
struct Shared {
    state: State,
    // the requests and responses carrying the list; when the last goes with the tasks not taken, nothing will run them
    carriers: usize,
}

enum State {
    // the response is not ready yet
    Collecting(Vec<Task>),
    // a runner takes them one at a time, so what is added meanwhile runs after them
    Running(VecDeque<Task>),
    // the last one has run, the runner was dropped, or no carrier is left to take them
    Finished,
}

impl Default for State {
    fn default() -> Self {
        Self::Collecting(Vec::new())
    }
}

impl BackgroundTasks {
    /// An empty list of tasks.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a task, which runs once the response has been sent, after the tasks added before it.
    ///
    /// # Errors
    ///
    /// Returns [`BackgroundTasksFinished`] when nothing would run the task: the response's tasks
    /// have all run, or were dropped by a timeout, a panic or the shutdown, or every request and
    /// response carrying the list was dropped without its tasks being taken. In a handler or a
    /// dependency, while the request still carries the list, it succeeds.
    pub fn add(
        &self,
        task: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), BackgroundTasksFinished> {
        match &mut self.shared().state {
            State::Collecting(tasks) => tasks.push(Box::pin(task)),
            State::Running(tasks) => tasks.push_back(Box::pin(task)),
            State::Finished => return Err(BackgroundTasksFinished),
        }
        Ok(())
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A task added to [`BackgroundTasks`] once nothing would run it, which is refused rather than dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error(
    "a background task was added after the response's background tasks had finished, so nothing would run it"
)]
#[non_exhaustive]
pub struct BackgroundTasksFinished;

impl fmt::Debug for BackgroundTasks {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tasks = match &self.shared().state {
            State::Collecting(tasks) => tasks.len(),
            State::Running(tasks) => tasks.len(),
            State::Finished => 0,
        };
        formatter
            .debug_struct("BackgroundTasks")
            .field("tasks", &tasks)
            .finish()
    }
}

/// Attaches `tasks` to `response`, so the server runs them once the response is sent.
///
/// A task added while they run, through a clone of `tasks`, runs after them. A response
/// dropped before it is sent, such as one a middleware replaced, finishes the list unless a
/// request still carries it.
pub fn attach_background_tasks(response: &mut Response, tasks: BackgroundTasks) {
    response.extensions_mut().insert(Carrier::new(tasks));
}

/// Gives `request` a list of background tasks, which [`request_background_tasks`] reads back, for a front-end whose handler and dependencies share one list.
///
/// Once the request is dropped, a list no response carries is finished, so a task added to
/// it later, as after a handler that failed, is refused rather than never run.
pub fn attach_request_background_tasks(request: &mut Request, tasks: BackgroundTasks) {
    request.extensions_mut().insert(Carrier::new(tasks));
}

/// The background tasks [`attach_request_background_tasks`] gave `request`, if any.
#[must_use]
pub fn request_background_tasks(request: &Request) -> Option<BackgroundTasks> {
    request
        .extensions()
        .get::<Carrier>()
        .map(|carrier| carrier.tasks().clone())
}

/// Runs `task` once the background tasks of `response` have all run, those added while they ran included, or once it is sent if it has none.
///
/// Final tasks run in the order they were attached, within the same background task timeout,
/// and a panic in a task before them skips them too.
pub fn attach_final_task(response: &mut Response, task: impl Future<Output = ()> + Send + 'static) {
    let extensions = response.extensions_mut();
    if let Some(finals) = extensions.get_mut::<FinalTasks>() {
        finals.push(Box::pin(task));
    } else {
        extensions.insert(FinalTasks::new(Box::pin(task)));
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    type Order = Arc<Mutex<Vec<&'static str>>>;

    fn record(order: &Order, event: &'static str) -> impl Future<Output = ()> + Send + 'static {
        let order = Arc::clone(order);
        async move {
            order
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event);
        }
    }

    fn recorded(order: &Order) -> Vec<&'static str> {
        order.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn is_finished(tasks: &BackgroundTasks) -> bool {
        matches!(tasks.shared().state, State::Finished)
    }

    #[tokio::test]
    async fn runs_the_tasks_attached_to_a_response_in_the_order_they_were_added() {
        let order = Order::default();
        let tasks = BackgroundTasks::new();
        let mut response = Response::default();

        tasks
            .add(record(&order, "first"))
            .expect("the list is not finished");
        attach_background_tasks(&mut response, tasks.clone());
        tasks
            .add(record(&order, "second"))
            .expect("the list is not finished");
        let queue = take_background_tasks(&mut response).expect("tasks were added");
        run_in_order(queue).await;

        assert_eq!(recorded(&order), ["first", "second"]);
        assert!(take_background_tasks(&mut response).is_none());
        assert!(is_finished(&tasks));
    }

    #[tokio::test]
    async fn refuses_a_task_added_once_the_others_have_run_or_were_dropped() {
        let (ran, dropped) = (BackgroundTasks::new(), BackgroundTasks::new());
        for tasks in [&ran, &dropped] {
            tasks.add(async {}).expect("the list is not finished");
        }
        let mut response = Response::default();
        attach_background_tasks(&mut response, ran.clone());
        let queue = take_background_tasks(&mut response).expect("a task was added");
        run_in_order(queue).await;
        attach_background_tasks(&mut response, dropped.clone());
        drop(take_background_tasks(&mut response));

        for tasks in [ran, dropped] {
            assert_eq!(tasks.add(async {}), Err(BackgroundTasksFinished));
            assert_eq!(format!("{tasks:?}"), "BackgroundTasks { tasks: 0 }");
        }
        assert_eq!(
            BackgroundTasksFinished.to_string(),
            "a background task was added after the response's background tasks had finished, so nothing would run it"
        );
    }

    #[tokio::test]
    async fn runs_a_task_added_while_the_others_run_after_them() {
        let order = Order::default();
        let tasks = BackgroundTasks::new();
        let mut response = Response::default();
        let adding = {
            let (order, tasks) = (Arc::clone(&order), tasks.clone());
            async move {
                tasks
                    .add(record(&order, "added by the first"))
                    .expect("the list is not finished");
                order
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push("first");
            }
        };

        tasks.add(adding).expect("the list is not finished");
        tasks
            .add(record(&order, "second"))
            .expect("the list is not finished");
        attach_background_tasks(&mut response, tasks.clone());
        let queue = take_background_tasks(&mut response).expect("tasks were added");
        tasks
            .add(record(&order, "added once taken"))
            .expect("the list is not finished");
        run_in_order(queue).await;

        assert_eq!(
            recorded(&order),
            ["first", "second", "added once taken", "added by the first"]
        );
        assert!(is_finished(&tasks));
    }

    #[test]
    fn a_response_without_tasks_finishes_its_list_at_once() {
        let tasks = BackgroundTasks::new();
        let mut response = Response::default();
        attach_background_tasks(&mut response, tasks.clone());

        assert!(take_background_tasks(&mut response).is_none());
        assert!(is_finished(&tasks));
        assert!(take_background_tasks(&mut Response::default()).is_none());
    }

    #[test]
    fn dropping_the_queue_unrun_finishes_the_list() {
        let tasks = BackgroundTasks::new();
        let mut response = Response::default();
        tasks.add(async {}).expect("the list is not finished");
        attach_background_tasks(&mut response, tasks.clone());

        let queue = take_background_tasks(&mut response);
        assert!(!is_finished(&tasks));
        drop(queue);

        assert!(is_finished(&tasks));
    }

    #[test]
    fn a_queue_once_empty_stays_finished() {
        let tasks = BackgroundTasks::new();
        let mut response = Response::default();
        tasks.add(async {}).expect("the list is not finished");
        attach_background_tasks(&mut response, tasks.clone());
        let mut queue = take_background_tasks(&mut response).expect("a task was added");

        assert!(queue.next().is_some());
        assert!(queue.next().is_none());
        assert!(is_finished(&tasks));
        assert!(queue.next().is_none());
    }

    #[test]
    fn a_list_attached_to_a_second_response_is_taken_by_the_first_only() {
        let tasks = BackgroundTasks::new();
        let (mut first, mut second) = (Response::default(), Response::default());
        tasks.add(async {}).expect("the list is not finished");
        attach_background_tasks(&mut first, tasks.clone());
        attach_background_tasks(&mut second, tasks.clone());

        let queue = take_background_tasks(&mut first);
        assert!(queue.is_some());
        assert!(take_background_tasks(&mut second).is_none());
        assert_eq!(format!("{tasks:?}"), "BackgroundTasks { tasks: 1 }");
        drop(queue);
        assert!(take_background_tasks(&mut second).is_none());
        assert_eq!(format!("{tasks:?}"), "BackgroundTasks { tasks: 0 }");
    }

    #[test]
    fn shows_how_many_tasks_it_holds() {
        let tasks = BackgroundTasks::new();
        tasks.add(async {}).expect("the list is not finished");

        assert_eq!(format!("{tasks:?}"), "BackgroundTasks { tasks: 1 }");
    }

    type Added = Arc<Mutex<Option<Result<(), BackgroundTasksFinished>>>>;

    // adds to the list when dropped, as a task's captured value may
    struct AddsWhenDropped {
        tasks: BackgroundTasks,
        added: Added,
    }

    impl Drop for AddsWhenDropped {
        fn drop(&mut self) {
            let added = self.tasks.add(async {});
            *self.added.lock().unwrap_or_else(PoisonError::into_inner) = Some(added);
        }
    }

    fn adding_when_dropped(
        tasks: &BackgroundTasks,
    ) -> (impl Future<Output = ()> + Send + 'static, Added) {
        let added = Arc::default();
        let guard = AddsWhenDropped {
            tasks: tasks.clone(),
            added: Arc::clone(&added),
        };
        (async move { drop(guard) }, added)
    }

    #[test]
    fn a_task_dropped_unrun_may_add_to_the_list_and_is_refused() {
        let (queued, collected) = (BackgroundTasks::new(), BackgroundTasks::new());
        let (in_queue, added_in_queue) = adding_when_dropped(&queued);
        let (in_list, added_in_list) = adding_when_dropped(&collected);
        queued.add(in_queue).expect("the list is not finished");
        collected.add(in_list).expect("the list is not finished");
        let mut response = Response::default();
        attach_background_tasks(&mut response, queued.clone());
        let queue = take_background_tasks(&mut response);
        attach_background_tasks(&mut response, collected.clone());

        drop(queue);
        drop(response);

        for added in [added_in_queue, added_in_list] {
            assert_eq!(
                *added.lock().unwrap_or_else(PoisonError::into_inner),
                Some(Err(BackgroundTasksFinished))
            );
        }
    }

    #[test]
    fn a_list_no_request_or_response_carries_any_more_is_finished() {
        let tasks = BackgroundTasks::new();
        let mut request = Request::default();
        attach_request_background_tasks(&mut request, tasks.clone());
        let copied = request.extensions().clone();
        let mut response = Response::default();
        attach_background_tasks(&mut response, tasks.clone());

        assert!(request_background_tasks(&request).is_some());
        assert!(request_background_tasks(&Request::default()).is_none());
        drop(request);
        drop(copied);
        tasks.add(async {}).expect("the response still carries it");
        drop(response);

        assert_eq!(tasks.add(async {}), Err(BackgroundTasksFinished));
        assert!(BackgroundTasks::new().add(async {}).is_ok());
    }

    #[tokio::test]
    async fn runs_the_final_tasks_after_every_task_those_added_while_running_included() {
        let order = Order::default();
        let tasks = BackgroundTasks::new();
        let adding = {
            let (order, tasks) = (Arc::clone(&order), tasks.clone());
            async move {
                tasks
                    .add(record(&order, "added while running"))
                    .expect("the list is not finished");
            }
        };
        tasks.add(adding).expect("the list is not finished");
        let mut response = Response::default();
        attach_final_task(&mut response, record(&order, "first final"));
        attach_background_tasks(&mut response, tasks.clone());
        attach_final_task(&mut response, {
            let (order, tasks) = (Arc::clone(&order), tasks.clone());
            async move {
                assert_eq!(tasks.add(async {}), Err(BackgroundTasksFinished));
                order
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push("second final");
            }
        });

        let queue = take_background_tasks(&mut response).expect("tasks were added");
        run_in_order(queue).await;

        assert_eq!(
            recorded(&order),
            ["added while running", "first final", "second final"]
        );
    }

    #[tokio::test]
    async fn runs_the_final_tasks_of_a_response_without_a_list() {
        let order = Order::default();
        let mut response = Response::default();
        attach_final_task(&mut response, record(&order, "final"));
        let mut empty = Response::default();
        attach_background_tasks(&mut empty, BackgroundTasks::new());
        attach_final_task(&mut empty, record(&order, "after none"));

        for mut response in [response, empty] {
            let queue = take_background_tasks(&mut response).expect("a final task was attached");
            run_in_order(queue).await;
        }

        assert_eq!(recorded(&order), ["final", "after none"]);
    }
}
