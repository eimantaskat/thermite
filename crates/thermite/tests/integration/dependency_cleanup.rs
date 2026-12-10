// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::stream;
use serde::Deserialize;
use thermite::{
    App, BackgroundTasks, Bytes, Closes, Dependency, Depends, Handler, HttpError, Model, Outcome,
    Query, Resolves, StartupError, State, StatusCode, StreamingResponse, TestClient,
};
#[cfg(feature = "websocket")]
use thermite::{CloseCode, WebSocket, WebSocketDisconnect, WebSocketException};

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

fn closed(name: &str, outcome: Outcome) -> String {
    format!("{name} closed {outcome:?}")
}

#[derive(Clone)]
struct Session(Log);

impl Dependency for Session {
    type Needs = State<Log>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::AfterResponse;

    async fn resolve(State(log): State<Log>) -> Result<Self, HttpError> {
        log.record("session resolved");
        Ok(Self(Log::clone(&log)))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("session", outcome));
        Ok(())
    }
}

#[derive(Clone)]
struct Transaction(Log);

impl Dependency for Transaction {
    type Needs = Depends<Session>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::AfterResponse;

    async fn resolve(Depends(session): Depends<Session>) -> Result<Self, HttpError> {
        session.0.record("transaction resolved");
        Ok(Self(session.0))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("transaction", outcome));
        Ok(())
    }
}

fn app(log: &Log) -> App {
    App::new().state(log.clone())
}

async fn create_item(
    Depends(transaction): Depends<Transaction>,
    _: Depends<Session>,
    tasks: BackgroundTasks,
) -> Result<&'static str, thermite::Error> {
    transaction.0.record("handler");
    tasks.add(async move { transaction.0.record("task") })?;
    Ok("created")
}

#[tokio::test]
async fn closes_each_dependency_once_after_the_background_tasks_the_last_resolved_first()
-> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).post("/items", create_item)?).await?;

    let response = client.post("/items").send().await?;

    assert_eq!(response.text()?, "created");
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "transaction resolved",
            "handler",
            "task",
            "transaction closed Succeeded",
            "session closed Succeeded",
        ]
    );
    client.stop().await;
    Ok(())
}

async fn create_with_follow_up(
    Depends(transaction): Depends<Transaction>,
    tasks: BackgroundTasks,
) -> Result<&'static str, thermite::Error> {
    let (log, more) = (transaction.0.clone(), tasks.clone());
    tasks.add(async move {
        log.record("task");
        let follow_up = log.clone();
        if more
            .add(async move { follow_up.record("follow-up") })
            .is_err()
        {
            log.record("follow-up refused");
        }
    })?;
    Ok("created")
}

#[tokio::test]
async fn closes_after_a_task_added_while_the_tasks_run() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).post("/items", create_with_follow_up)?).await?;

    let response = client.post("/items").send().await?;

    assert_eq!(response.text()?, "created");
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "transaction resolved",
            "task",
            "follow-up",
            "transaction closed Succeeded",
            "session closed Succeeded",
        ]
    );
    client.stop().await;
    Ok(())
}

async fn stream_items(Depends(session): Depends<Session>) -> StreamingResponse {
    let chunks = ["a", "b"].map(Bytes::from);
    session.0.record("handler");
    StreamingResponse::new(stream::iter(chunks))
}

#[tokio::test]
async fn closes_once_a_streamed_body_has_been_sent() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", stream_items)?).await?;

    let mut response = client.get("/items").stream().await?;
    let mut chunks = Vec::new();
    let before_the_end = log.recorded();
    while let Some(chunk) = response.chunk().await {
        chunks.push(chunk?);
    }

    assert_eq!(chunks, ["a", "b"]);
    assert_eq!(before_the_end, ["session resolved", "handler"]);
    assert_eq!(
        log.recorded(),
        ["session resolved", "handler", "session closed Succeeded"]
    );
    client.stop().await;
    Ok(())
}

async fn refuse_item(
    Depends(transaction): Depends<Transaction>,
    tasks: BackgroundTasks,
) -> Result<&'static str, thermite::Error> {
    tasks.add(async move { transaction.0.record("task") })?;
    Err(HttpError::new(StatusCode::NOT_FOUND, "Item not found").into())
}

#[tokio::test]
async fn closes_failed_and_drops_the_tasks_when_the_handler_answers_an_error() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).post("/items", refuse_item)?).await?;

    let response = client.post("/items").send().await?;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "transaction resolved",
            "transaction closed Failed",
            "session closed Failed",
        ]
    );
    client.stop().await;
    Ok(())
}

async fn missing_item(Depends(session): Depends<Session>) -> (StatusCode, &'static str) {
    session.0.record("handler");
    (StatusCode::NOT_FOUND, "missing")
}

#[tokio::test]
async fn an_error_status_returned_as_data_is_a_success_as_in_fastapi() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", missing_item)?).await?;

    let response = client.get("/items").send().await?;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        log.recorded(),
        ["session resolved", "handler", "session closed Succeeded"]
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Refusal;

impl Dependency for Refusal {
    type Needs = ();
    type Rejection = HttpError;

    async fn resolve((): ()) -> Result<Self, HttpError> {
        Err(HttpError::new(StatusCode::BAD_REQUEST, "refused"))
    }
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    limit: i64,
}

async fn list_items(
    _: Depends<Session>,
    _: Depends<Refusal>,
    Query(paging): Query<Paging>,
) -> String {
    paging.limit.to_string()
}

#[tokio::test]
async fn closes_failed_what_resolved_before_an_extractor_that_rejects() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", list_items)?).await?;

    let refused = client.get("/items?limit=1").send().await?;
    let after_refusal = log.recorded();
    let invalid = client.get("/items?limit=x").send().await?;

    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(after_refusal, ["session resolved", "session closed Failed"]);
    // the parameters are validated before any extractor runs, where FastAPI resolves dependencies first
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(log.recorded(), after_refusal);
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Commit(Log);

impl Dependency for Commit {
    type Needs = Depends<Session>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(Depends(session): Depends<Session>) -> Result<Self, HttpError> {
        Ok(Self(session.0))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("commit", outcome));
        Err(HttpError::new(StatusCode::CONFLICT, "Conflict on commit"))
    }
}

async fn update_item(
    Depends(commit): Depends<Commit>,
    tasks: BackgroundTasks,
) -> Result<&'static str, thermite::Error> {
    commit.0.record("handler");
    tasks.add(async move { commit.0.record("task") })?;
    Ok("updated")
}

#[tokio::test]
async fn a_function_scoped_dependency_that_fails_to_close_answers_in_place_of_the_handler()
-> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).put("/items", update_item)?).await?;

    let response = client.put("/items").send().await?;

    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(response.text()?, r#"{"detail":"Conflict on commit"}"#);
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "handler",
            "commit closed Succeeded",
            "session closed Failed",
        ]
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Flaky(Log);

impl Dependency for Flaky {
    type Needs = Depends<Session>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::AfterResponse;

    async fn resolve(Depends(session): Depends<Session>) -> Result<Self, HttpError> {
        Ok(Self(session.0))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("flaky", outcome));
        Err(HttpError::new(StatusCode::CONFLICT, "too late"))
    }
}

async fn read_flaky(_: Depends<Flaky>) -> &'static str {
    "sent"
}

#[tokio::test]
async fn a_failure_to_close_once_the_response_is_sent_leaves_it_and_fails_the_next() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", read_flaky)?).await?;

    let response = client.get("/items").send().await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "flaky closed Succeeded",
            "session closed Failed",
        ]
    );
    client.stop().await;
    Ok(())
}

// a handler that panics is what the test is about
#[allow(clippy::panic)]
async fn crash(Depends(session): Depends<Session>) -> &'static str {
    session.0.record("handler");
    panic!("boom")
}

#[tokio::test]
async fn closes_failed_when_the_handler_panics() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/crash", crash)?)
        .await?
        .catch_panics();

    let response = client.get("/crash").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        log.recorded(),
        ["session resolved", "handler", "session closed Failed"]
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
async fn greet(socket: WebSocket, Depends(session): Depends<Session>) {
    if let Ok(mut connection) = socket.accept().await {
        let _ = connection.send_text("hello").await;
        session.0.record("sent");
    }
}

#[cfg(feature = "websocket")]
async fn listen(
    socket: WebSocket,
    Depends(session): Depends<Session>,
) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    session.0.record("accepted");
    connection.receive_text().await?;
    Ok(())
}

#[cfg(feature = "websocket")]
async fn refuse(
    socket: WebSocket,
    Depends(session): Depends<Session>,
) -> Result<(), WebSocketException> {
    let _connection = socket.accept().await?;
    session.0.record("refusing");
    Err(WebSocketException::new(CloseCode::POLICY_VIOLATION))
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_exception_closes_the_dependencies_as_failed() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).websocket("/refuse", refuse)?).await?;

    let mut socket = client.websocket("/refuse").connect().await?;
    let closed = socket.receive_text().await.err().ok_or("still open")?;

    assert_eq!(closed.code(), CloseCode::POLICY_VIOLATION);
    assert_eq!(
        log.recorded(),
        ["session resolved", "refusing", "session closed Failed"]
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_closes_its_dependencies_once_its_handler_returns() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(
        app(&log)
            .websocket("/greet", greet)?
            .websocket("/listen", listen)?,
    )
    .await?;

    let mut greeted = client.websocket("/greet").connect().await?;
    let greeting = greeted.receive_text().await?;
    greeted.close(CloseCode::NORMAL, "").await;
    let after_greeting = log.recorded();
    let mut listening = client.websocket("/listen").connect().await?;
    listening.close(CloseCode::NORMAL, "").await;

    assert_eq!(greeting, "hello");
    assert_eq!(
        after_greeting,
        ["session resolved", "sent", "session closed Succeeded"]
    );
    assert_eq!(
        log.recorded()[3..],
        ["session resolved", "accepted", "session closed Failed"]
    );
    client.stop().await;
    Ok(())
}

// numbered by how many were resolved before it in the request
#[derive(Clone)]
struct Fresh(Log, usize);

impl Dependency for Fresh {
    type Needs = Depends<Session>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::AfterResponse;
    const RESOLVES: Resolves = Resolves::EachUse;

    async fn resolve(Depends(Session(log)): Depends<Session>) -> Result<Self, HttpError> {
        let number = log
            .recorded()
            .iter()
            .filter(|event| event.starts_with("fresh"))
            .count();
        log.record(format!("fresh {number} resolved"));
        Ok(Self(log, number))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed(&format!("fresh {}", self.1), outcome));
        Ok(())
    }
}

#[derive(Clone)]
struct Pair(usize);

impl Dependency for Pair {
    type Needs = Depends<Fresh>;
    type Rejection = HttpError;

    async fn resolve(Depends(Fresh(_, number)): Depends<Fresh>) -> Result<Self, HttpError> {
        Ok(Self(number))
    }
}

async fn read_fresh(
    Depends(Fresh(_, first)): Depends<Fresh>,
    Depends(Pair(second)): Depends<Pair>,
    Depends(Fresh(_, third)): Depends<Fresh>,
) -> String {
    format!("{first} {second} {third}")
}

#[tokio::test]
async fn resolves_and_closes_a_dependency_again_for_each_use_the_last_resolved_first() -> TestResult
{
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/fresh", read_fresh)?).await?;

    let response = client.get("/fresh").send().await?;

    assert_eq!(response.text()?, "0 1 2");
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "fresh 0 resolved",
            "fresh 1 resolved",
            "fresh 2 resolved",
            "fresh 2 closed Succeeded",
            "fresh 1 closed Succeeded",
            "fresh 0 closed Succeeded",
            "session closed Succeeded",
        ]
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Refused;

impl Dependency for Refused {
    type Needs = ();
    type Rejection = HttpError;
    const RESOLVES: Resolves = Resolves::EachUse;

    async fn resolve((): ()) -> Result<Self, HttpError> {
        Err(HttpError::new(StatusCode::FORBIDDEN, "refused"))
    }
}

async fn refuse_fresh(_: Depends<Fresh>, _: Depends<Refused>) -> &'static str {
    "unreachable"
}

#[tokio::test]
async fn closes_failed_what_resolved_for_each_use_before_one_that_fails() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/refused", refuse_fresh)?).await?;

    let response = client.get("/refused").send().await?;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "fresh 0 resolved",
            "fresh 0 closed Failed",
            "session closed Failed",
        ]
    );
    client.stop().await;
    Ok(())
}

async fn read_one_fresh(Depends(Fresh(_, number)): Depends<Fresh>) -> String {
    number.to_string()
}

#[tokio::test]
async fn a_route_dependency_resolved_for_each_use_resolves_again_for_the_handler() -> TestResult {
    let log = Log::default();
    let client =
        TestClient::start(app(&log).get("/fresh", read_one_fresh.dependency::<Fresh>())?).await?;

    let response = client.get("/fresh").send().await?;

    assert_eq!(response.text()?, "1");
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "fresh 0 resolved",
            "fresh 1 resolved",
            "fresh 1 closed Succeeded",
            "fresh 0 closed Succeeded",
            "session closed Succeeded",
        ]
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Owned(Arc<Log>);

impl Dependency for Owned {
    type Needs = State<Log>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(State(log): State<Log>) -> Result<Self, HttpError> {
        Ok(Self(Arc::new(Log::clone(&log))))
    }

    async fn close(self, _: Outcome) -> Result<(), HttpError> {
        self.0
            .record(format!("copies {}", Arc::strong_count(&self.0)));
        Ok(())
    }
}

async fn read_owned(Depends(first): Depends<Owned>, Depends(second): Depends<Owned>) -> String {
    Arc::strong_count(&first.0)
        .max(Arc::strong_count(&second.0))
        .to_string()
}

#[tokio::test]
async fn close_gets_the_last_copy_once_the_handler_has_returned() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/owned", read_owned)?).await?;

    let response = client.get("/owned").send().await?;

    assert_eq!(response.text()?, "3");
    assert_eq!(log.recorded(), ["copies 1"]);
    client.stop().await;
    Ok(())
}

// what closes on a task of its own is awaited for, a step at a time
async fn eventually(log: &Log, expected: &[&str]) -> Vec<String> {
    for _ in 0..100 {
        if log.recorded() == expected {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    log.recorded()
}

async fn break_stream(Depends(session): Depends<Session>) -> StreamingResponse {
    session.0.record("handler");
    StreamingResponse::from_results(stream::iter([
        Ok(Bytes::from("a")),
        Err(std::io::Error::other("lost the database")),
    ]))
}

#[tokio::test]
async fn closes_failed_when_a_streamed_body_fails_though_its_tasks_are_skipped() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", break_stream)?).await?;

    let failed = client.get("/items").send().await;
    let expected = ["session resolved", "handler", "session closed Failed"];

    assert!(failed.is_err());
    assert_eq!(eventually(&log, &expected).await, expected);
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Exploding(Log);

impl Dependency for Exploding {
    type Needs = Depends<Session>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(Depends(session): Depends<Session>) -> Result<Self, HttpError> {
        Ok(Self(session.0))
    }

    // a close that panics is what the test is about
    #[allow(clippy::panic)]
    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("exploding", outcome));
        panic!("boom")
    }
}

async fn read_exploding(_: Depends<Exploding>) -> &'static str {
    "never sent"
}

#[tokio::test]
async fn a_close_that_panics_leaves_the_rest_to_close_failed() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", read_exploding)?)
        .await?
        .catch_panics();

    let response = client.get("/items").send().await?;
    let expected = [
        "session resolved",
        "exploding closed Succeeded",
        "session closed Failed",
    ];

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(eventually(&log, &expected).await, expected);
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Forgotten(Log);

impl Dependency for Forgotten {
    type Needs = State<Log>;
    type Rejection = HttpError;

    async fn resolve(State(log): State<Log>) -> Result<Self, HttpError> {
        Ok(Self(Log::clone(&log)))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.record(closed("forgotten", outcome));
        Ok(())
    }
}

async fn read_forgotten(Depends(forgotten): Depends<Forgotten>) -> &'static str {
    forgotten.0.record("handler");
    "read"
}

#[tokio::test]
async fn a_dependency_that_never_closes_is_not_closed() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).get("/items", read_forgotten)?).await?;

    client.get("/items").send().await?;

    assert_eq!(log.recorded(), ["handler"]);
    client.stop().await;
    Ok(())
}

async fn stream_committed(_: Depends<Transaction>, _: Depends<Commit>) -> &'static str {
    "streamed"
}

#[derive(Clone)]
struct StreamSession;

impl Dependency for StreamSession {
    type Needs = Depends<Commit>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::AfterResponse;

    async fn resolve(_: Depends<Commit>) -> Result<Self, HttpError> {
        Ok(Self)
    }
}

async fn read_stream_session(_: Depends<StreamSession>) -> &'static str {
    "never"
}

#[tokio::test]
async fn refuses_to_start_a_dependency_closing_after_the_response_that_needs_one_closing_before()
-> TestResult {
    let log = Log::default();
    let allowed = TestClient::start(app(&log).get("/allowed", stream_committed)?).await;
    let refused = TestClient::start(app(&log).get("/items", read_stream_session)?).await;

    let Some(thermite::ServerError::Startup(error)) = refused.err() else {
        return Err("the app started".into());
    };
    assert!(allowed.is_ok());
    assert!(matches!(
        error.downcast_ref::<StartupError>(),
        Some(StartupError::DependencyScope { dependency, needs, .. })
            if dependency.ends_with("StreamSession") && needs.ends_with("Commit")
    ));
    assert_eq!(
        error.to_string(),
        format!(
            "GET /items takes the dependency {}, which closes after the response, but needs {}, which closes before it",
            std::any::type_name::<StreamSession>(),
            std::any::type_name::<Commit>()
        )
    );
    Ok(())
}

#[cfg(feature = "websocket")]
#[derive(Clone)]
struct Guard;

#[cfg(feature = "websocket")]
impl Dependency for Guard {
    type Needs = ();
    type Rejection = HttpError;

    async fn resolve((): ()) -> Result<Self, HttpError> {
        Err(HttpError::new(StatusCode::FORBIDDEN, "refused"))
    }
}

#[cfg(feature = "websocket")]
async fn refused_socket(socket: WebSocket, _: Depends<Flaky>, _: Depends<Guard>) {
    let _ = socket;
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_dependency_failing_to_close_answers_in_place_of_a_websocket_rejection() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(app(&log).websocket("/refused", refused_socket)?).await?;

    let denied = client.websocket("/refused").connect().await;

    match denied {
        Err(thermite::TestWebSocketError::Denied(response)) => {
            assert_eq!(response.status(), StatusCode::CONFLICT);
        }
        _ => return Err("the handshake was not denied".into()),
    }
    assert_eq!(
        log.recorded(),
        [
            "session resolved",
            "flaky closed Failed",
            "session closed Failed"
        ]
    );
    client.stop().await;
    Ok(())
}
