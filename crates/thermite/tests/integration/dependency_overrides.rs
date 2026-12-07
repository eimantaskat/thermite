// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use thermite::{
    App, Closes, Dependency, Depends, HttpError, Model, Outcome, Query, Resolves, ServerError,
    StartupError, State, StatusCode, TestClient,
};
#[cfg(feature = "websocket")]
use thermite::{CloseCode, WebSocket};

use crate::support::{TestResult, with_docs};

// never added, so a route resolving through it doesn't start
struct Database;

#[derive(Clone)]
struct CurrentUser(String);

impl Dependency for CurrentUser {
    type Needs = State<Database>;
    type Rejection = HttpError;

    async fn resolve(_: State<Database>) -> Result<Self, HttpError> {
        Ok(Self("from the database".to_owned()))
    }
}

async fn tester() -> Result<CurrentUser, HttpError> {
    Ok(CurrentUser("tester".to_owned()))
}

async fn read_me(Depends(CurrentUser(name)): Depends<CurrentUser>) -> String {
    name
}

#[tokio::test]
async fn resolves_a_dependency_with_its_override_without_the_state_it_needs() -> TestResult {
    let client =
        TestClient::start(App::new().get("/me", read_me)?.dependency_override(tester)).await?;

    let response = client.get("/me").send().await?;

    assert_eq!(response.text()?, "tester");
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Greeting(String);

impl Dependency for Greeting {
    type Needs = Depends<CurrentUser>;
    type Rejection = HttpError;

    async fn resolve(Depends(CurrentUser(name)): Depends<CurrentUser>) -> Result<Self, HttpError> {
        Ok(Self(format!("hello {name}")))
    }
}

async fn greet(Depends(Greeting(greeting)): Depends<Greeting>) -> String {
    greeting
}

#[tokio::test]
async fn overrides_a_dependency_another_one_needs_on_routes_added_after_it() -> TestResult {
    let client = TestClient::start(
        App::new()
            .dependency_override(tester)
            .get("/greeting", greet)?,
    )
    .await?;

    let response = client.get("/greeting").send().await?;

    assert_eq!(response.text()?, "hello tester");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_the_rejection_of_an_override_that_fails() -> TestResult {
    let client = TestClient::start(App::new().get("/greeting", greet)?.dependency_override(
        || async {
            Err::<CurrentUser, _>(HttpError::new(StatusCode::UNAUTHORIZED, "not signed in"))
        },
    ))
    .await?;

    let response = client.get("/greeting").send().await?;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.text()?, r#"{"detail":"not signed in"}"#);
    client.stop().await;
    Ok(())
}

async fn greet_twice(
    Depends(CurrentUser(name)): Depends<CurrentUser>,
    Depends(Greeting(greeting)): Depends<Greeting>,
) -> String {
    format!("{greeting}, {name}")
}

#[tokio::test]
async fn runs_an_override_once_per_request() -> TestResult {
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let client = TestClient::start(
        App::new()
            .get("/greeting", greet_twice)?
            .dependency_override(move || {
                let run = counted.fetch_add(1, Ordering::SeqCst) + 1;
                async move { Ok(CurrentUser(format!("tester {run}"))) }
            }),
    )
    .await?;

    let first = client.get("/greeting").send().await?;
    let second = client.get("/greeting").send().await?;

    assert_eq!(first.text()?, "hello tester 1, tester 1");
    assert_eq!(second.text()?, "hello tester 2, tester 2");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Ticket(String);

impl Dependency for Ticket {
    type Needs = State<Database>;
    type Rejection = HttpError;
    const RESOLVES: Resolves = Resolves::EachUse;

    async fn resolve(_: State<Database>) -> Result<Self, HttpError> {
        Ok(Self("from the database".to_owned()))
    }
}

async fn read_tickets(
    Depends(Ticket(first)): Depends<Ticket>,
    Depends(Ticket(second)): Depends<Ticket>,
) -> String {
    format!("{first}, {second}")
}

#[tokio::test]
async fn runs_the_override_of_a_dependency_resolved_for_each_use_once_per_use() -> TestResult {
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let client = TestClient::start(
        App::new()
            .get("/tickets", read_tickets)?
            .dependency_override(move || {
                let run = counted.fetch_add(1, Ordering::SeqCst) + 1;
                async move { Ok(Ticket(format!("ticket {run}"))) }
            }),
    )
    .await?;

    let response = client.get("/tickets").send().await?;

    assert_eq!(response.text()?, "ticket 1, ticket 2");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_second_override_replaces_the_first() -> TestResult {
    let client = TestClient::start(
        App::new()
            .get("/me", read_me)?
            .dependency_override(|| async { Ok(CurrentUser("first".to_owned())) })
            .dependency_override(|| async { Ok(CurrentUser("second".to_owned())) }),
    )
    .await?;

    let response = client.get("/me").send().await?;

    assert_eq!(response.text()?, "second");
    client.stop().await;
    Ok(())
}

async fn read_me_and_database(
    Depends(CurrentUser(name)): Depends<CurrentUser>,
    _: State<Database>,
) -> String {
    name
}

#[tokio::test]
async fn still_needs_a_state_taken_outside_the_overridden_dependency() -> TestResult {
    let refused = TestClient::start(
        App::new()
            .get("/me", read_me_and_database)?
            .dependency_override(tester),
    )
    .await;

    let Some(ServerError::Startup(error)) = refused.err() else {
        return Err("the app started".into());
    };
    assert!(matches!(
        error.downcast_ref::<StartupError>(),
        Some(StartupError::MissingState { state, .. }) if state.ends_with("Database")
    ));
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct TokenQuery {
    token: String,
}

#[derive(Clone)]
struct Token(String);

impl Dependency for Token {
    type Needs = Query<TokenQuery>;
    type Rejection = HttpError;

    async fn resolve(Query(query): Query<TokenQuery>) -> Result<Self, HttpError> {
        Ok(Self(query.token))
    }
}

async fn read_token(Depends(Token(token)): Depends<Token>) -> String {
    token
}

fn token_app() -> Result<App, thermite::RouteError> {
    App::new().get("/token", read_token)
}

#[tokio::test]
async fn still_validates_and_documents_the_parameters_of_the_overridden_dependency() -> TestResult {
    let original = TestClient::start(with_docs(token_app()?)).await?;
    let overridden = TestClient::start(with_docs(
        token_app()?.dependency_override(|| async { Ok(Token("overridden".to_owned())) }),
    ))
    .await?;

    let missing = overridden.get("/token").send().await?;
    let given = overridden.get("/token?token=given").send().await?;
    assert_eq!(missing.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(given.text()?, "overridden");
    #[cfg(feature = "openapi")]
    {
        let docs = overridden.get("/openapi.json").send().await?;
        let original_docs = original.get("/openapi.json").send().await?;
        assert_eq!(docs.text()?, original_docs.text()?);
    }
    original.stop().await;
    overridden.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Transaction(Arc<Mutex<Vec<Outcome>>>);

impl Dependency for Transaction {
    type Needs = State<Database>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(_: State<Database>) -> Result<Self, HttpError> {
        Ok(Self(Arc::default()))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(outcome);
        Ok(())
    }
}

async fn write(_: Depends<Transaction>) -> &'static str {
    "written"
}

#[tokio::test]
async fn closes_the_value_an_override_makes() -> TestResult {
    let closed = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&closed);
    let client = TestClient::start(App::new().post("/items", write)?.dependency_override(
        move || {
            let transaction = Transaction(Arc::clone(&shared));
            async move { Ok(transaction) }
        },
    ))
    .await?;

    let response = client.post("/items").send().await?;

    assert_eq!(response.text()?, "written");
    assert_eq!(
        *closed.lock().unwrap_or_else(PoisonError::into_inner),
        [Outcome::Succeeded]
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Commit;

impl Dependency for Commit {
    type Needs = ();
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve((): ()) -> Result<Self, HttpError> {
        Ok(Self)
    }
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
    "streamed"
}

#[tokio::test]
async fn an_overridden_dependency_closing_after_the_response_no_longer_needs_one_closing_before()
-> TestResult {
    let app = || App::new().get("/items", read_stream_session);
    let outer =
        TestClient::start(app()?.dependency_override(|| async { Ok(StreamSession) })).await?;
    let inner = TestClient::start(app()?.dependency_override(|| async { Ok(Commit) })).await;

    let response = outer.get("/items").send().await?;

    assert_eq!(response.text()?, "streamed");
    assert!(matches!(
        inner.err(),
        Some(ServerError::Startup(error))
            if matches!(error.downcast_ref::<StartupError>(), Some(StartupError::DependencyScope { .. }))
    ));
    outer.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
async fn greet_socket(socket: WebSocket, Depends(Greeting(greeting)): Depends<Greeting>) {
    if let Ok(mut connection) = socket.accept().await {
        let _ = connection.send_text(greeting).await;
    }
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_takes_the_override_too() -> TestResult {
    let client = TestClient::start(
        App::new()
            .websocket("/greeting", greet_socket)?
            .dependency_override(tester),
    )
    .await?;

    let mut socket = client.websocket("/greeting").connect().await?;
    let greeting = socket.receive_text().await?;
    socket.close(CloseCode::NORMAL, "").await;

    assert_eq!(greeting, "hello tester");
    client.stop().await;
    Ok(())
}
