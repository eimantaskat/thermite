// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::future::{Future, ready};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use thermite::{
    App, Arguments, BackgroundTasks, BackgroundTasksFinished, Dependency, Depends, Error,
    FromRequest, HttpError, IntoResponse, Model, Path, Request, Requirements, Response, State,
    StatusCode, TestClient,
};

use crate::support::TestResult;

// the test keeps a clone, to read what the app recorded
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn record(&self, event: impl Into<String>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.into());
    }

    fn recorded(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[derive(Clone)]
struct Audit;

impl Dependency for Audit {
    type Needs = (State<Log>, BackgroundTasks);
    type Rejection = Error;

    async fn resolve((State(log), tasks): Self::Needs) -> Result<Self, Error> {
        log.record("audit resolved");
        tasks.add(async move { log.record("audit task") })?;
        Ok(Self)
    }
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: i64,
}

async fn read_item(
    _: Depends<Audit>,
    Path(path): Path<ItemPath>,
    State(log): State<Log>,
    tasks: BackgroundTasks,
) -> Result<String, Error> {
    let item_id = path.item_id;
    tasks.add(async move { log.record(format!("item {item_id} task")) })?;
    Ok(format!("item {item_id}"))
}

async fn missing(
    State(log): State<Log>,
    tasks: BackgroundTasks,
) -> Result<(StatusCode, &'static str), Error> {
    tasks.add(async move { log.record("missing task") })?;
    Ok((StatusCode::NOT_FOUND, "missing"))
}

async fn refused(State(log): State<Log>, tasks: BackgroundTasks) -> Result<String, Error> {
    tasks.add(async move { log.record("refused task") })?;
    Err(HttpError::new(StatusCode::FORBIDDEN, "refused").into())
}

async fn failed(State(log): State<Log>, tasks: BackgroundTasks) -> Result<String, Error> {
    tasks.add(async move { log.record("failed task") })?;
    Err(std::fmt::Error.into())
}

// refused only once the dependencies before it have run, unlike what the core validates
struct Unauthorized;

impl FromRequest for Unauthorized {
    type Rejection = HttpError;

    fn from_request(
        _: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, HttpError>> + Send {
        ready(Err(HttpError::new(StatusCode::UNAUTHORIZED, "who are you")))
    }
}

async fn rejected(_: Depends<Audit>, _: Unauthorized) {}

// reaches the tasks through extractors of the framework, so it forwards what they require
struct Audited;

impl FromRequest for Audited {
    type Rejection = Response;

    fn require(requirements: &mut Requirements) {
        <(State<Log>, BackgroundTasks)>::require(requirements);
    }

    async fn from_request(request: &Request, arguments: &Arguments) -> Result<Self, Response> {
        let (State(log), tasks) =
            <(State<Log>, BackgroundTasks)>::from_request(request, arguments).await?;
        tasks
            .add(async move { log.record("audited task") })
            .map_err(|finished| Error::from(finished).into_response())?;
        Ok(Self)
    }
}

async fn audited(_: Audited) -> &'static str {
    "audited"
}

async fn items(log: &Log) -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new()
        .state(log.clone())
        .get("/items/{item_id}", read_item)?
        .get("/missing", missing)?
        .get("/refused", refused)?
        .get("/failed", failed)?
        .get("/rejected", rejected)?
        .get("/audited", audited)?;
    Ok(TestClient::start(app).await?)
}

#[tokio::test]
async fn runs_the_tasks_of_the_handler_and_its_dependencies_after_the_response() -> TestResult {
    let log = Log::default();
    let client = items(&log).await?;

    let response = client.get("/items/7").send().await?;
    client.stop().await;

    assert_eq!(response.text()?, "item 7");
    assert_eq!(
        log.recorded(),
        ["audit resolved", "audit task", "item 7 task"]
    );
    Ok(())
}

#[tokio::test]
async fn runs_the_tasks_of_a_response_the_handler_chose_an_error_status_for() -> TestResult {
    let log = Log::default();
    let client = items(&log).await?;

    let response = client.get("/missing").send().await?;
    client.stop().await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(log.recorded(), ["missing task"]);
    Ok(())
}

#[tokio::test]
async fn runs_no_tasks_when_the_handler_answers_with_an_error() -> TestResult {
    let log = Log::default();
    let client = items(&log).await?;

    let refused = client.get("/refused").send().await?;
    let failed = client.get("/failed").send().await?;
    client.stop().await;

    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(log.recorded(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn runs_no_tasks_when_an_extractor_rejects_the_request() -> TestResult {
    let log = Log::default();
    let client = items(&log).await?;

    let response = client.get("/rejected").send().await?;
    client.stop().await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(log.recorded(), ["audit resolved"]);
    Ok(())
}

#[tokio::test]
async fn runs_the_tasks_of_an_extractor_of_the_users_own_that_forwards_what_it_requires()
-> TestResult {
    let log = Log::default();
    let client = items(&log).await?;

    let response = client.get("/audited").send().await?;
    client.stop().await;

    assert_eq!(response.text()?, "audited");
    assert_eq!(log.recorded(), ["audited task"]);
    Ok(())
}

// keeps the list of the last request that took one, to add to it once that request is over
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Option<BackgroundTasks>>>);

impl Kept {
    fn keep(&self, tasks: &BackgroundTasks) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(tasks.clone());
    }

    fn take(&self) -> Option<BackgroundTasks> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

async fn keeping(State(kept): State<Kept>, tasks: BackgroundTasks) -> Result<&'static str, Error> {
    tasks.add(async {})?;
    kept.keep(&tasks);
    Ok("kept")
}

async fn keeping_and_failing(
    State(kept): State<Kept>,
    tasks: BackgroundTasks,
) -> Result<&'static str, Error> {
    kept.keep(&tasks);
    Err(HttpError::new(StatusCode::CONFLICT, "failed").into())
}

async fn adding_to_the_kept(State(kept): State<Kept>) -> Result<&'static str, Error> {
    let tasks = kept.take().unwrap_or_default();
    tasks.add(async {})?;
    Ok("added")
}

#[tokio::test]
async fn refuses_a_task_added_through_a_copy_kept_past_the_request() -> TestResult {
    let kept = Kept::default();
    let app = App::new()
        .state(kept.clone())
        .get("/keep", keeping)?
        .get("/fail", keeping_and_failing)?;
    let client = TestClient::start(app).await?;

    for (path, status) in [("/keep", StatusCode::OK), ("/fail", StatusCode::CONFLICT)] {
        let response = client.get(path).send().await?;
        let tasks = kept.take().ok_or("the handler kept its tasks")?;

        assert_eq!(response.status(), status, "{path}");
        assert!(
            matches!(tasks.add(async {}), Err(BackgroundTasksFinished { .. })),
            "{path}"
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_handler_whose_task_is_refused_answers_500() -> TestResult {
    let kept = Kept::default();
    let app = App::new()
        .state(kept.clone())
        .get("/keep", keeping)?
        .get("/add", adding_to_the_kept)?;
    let client = TestClient::start(app).await?;

    client.get("/keep").send().await?;
    let response = client.get("/add").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    Ok(())
}
