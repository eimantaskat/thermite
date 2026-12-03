// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::future::{Ready, ready};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
#[cfg(feature = "openapi")]
use serde_json::{Value, json};
use thermite::{
    App, Closes, Dependency, Depends, Handler, Header, HttpError, Model, Outcome, Router,
    ServerError, StartupError, State, StatusCode, TestClient, get, routes,
};
#[cfg(feature = "websocket")]
use thermite::{TestWebSocketError, WebSocket, WebSocketHandler as _, websocket};

use crate::support::{DOCS_STATUS, TestResult, with_docs};

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn push(&self, entry: impl Into<String>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(entry.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

// one dependency type per name, each logging that it ran
#[derive(Clone)]
struct Step<const NAME: char>;

impl<const NAME: char> Dependency for Step<NAME> {
    type Needs = State<Log>;
    type Rejection = HttpError;

    async fn resolve(State(log): State<Log>) -> Result<Self, HttpError> {
        log.push(NAME);
        Ok(Self)
    }
}

#[get("/items", dependencies(Step<'r'>))]
async fn read_items(_: Depends<Step<'h'>>, State(log): State<Log>) -> &'static str {
    log.push("handler");
    "the items"
}

fn app_with(log: &Log) -> Result<App, thermite::RouteError> {
    let inner = Router::new()
        .dependency::<Step<'i'>>()
        .routes(routes![read_items]);
    let outer = Router::new()
        .prefix("/shop")
        .include_router(inner)
        .dependency::<Step<'o'>>();
    App::new()
        .state(log.clone())
        .dependency::<Step<'a'>>()
        .include_router(outer)
}

#[tokio::test]
async fn runs_the_app_then_each_router_outermost_first_then_the_route_then_the_handler()
-> TestResult {
    let log = Log::default();
    let client = TestClient::start(app_with(&log)?).await?;

    let response = client.get("/shop/items").send().await?;

    assert_eq!(response.text()?, "the items");
    assert_eq!(log.take(), ["a", "o", "i", "r", "h", "handler"]);
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct TokenHeader {
    x_token: String,
}

#[derive(Clone)]
struct VerifiedToken(String);

impl Dependency for VerifiedToken {
    type Needs = (Header<TokenHeader>, State<Log>);
    type Rejection = HttpError;

    async fn resolve(
        (Header(header), State(log)): (Header<TokenHeader>, State<Log>),
    ) -> Result<Self, HttpError> {
        log.push("token checked");
        if header.x_token == "secret" {
            Ok(Self(header.x_token))
        } else {
            Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "X-Token header invalid",
            ))
        }
    }
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct AgentHeader {
    user_agent: String,
}

async fn read_token(
    Depends(VerifiedToken(token)): Depends<VerifiedToken>,
    State(log): State<Log>,
) -> String {
    log.push("handler");
    token
}

async fn read_agent(Header(header): Header<AgentHeader>) -> String {
    header.user_agent
}

fn guarded(log: &Log) -> Result<App, thermite::RouteError> {
    App::new().state(log.clone()).include_router(
        Router::new()
            .dependency::<VerifiedToken>()
            .get("/token", read_token)
            .get("/agent", read_agent),
    )
}

#[tokio::test]
async fn a_rejection_answers_in_place_of_every_route_of_the_router() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(guarded(&log)?).await?;

    let token = client
        .get("/token")
        .header("x-token", "guess")
        .send()
        .await?;
    let agent = client
        .get("/agent")
        .header("x-token", "guess")
        .header("user-agent", "tests")
        .send()
        .await?;

    for response in [token, agent] {
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.text()?, r#"{"detail":"X-Token header invalid"}"#);
    }
    assert_eq!(log.take(), ["token checked", "token checked"]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_handler_gets_the_value_the_route_dependency_resolved_once() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(guarded(&log)?).await?;

    let response = client
        .get("/token")
        .header("x-token", "secret")
        .send()
        .await?;

    assert_eq!(response.text()?, "secret");
    assert_eq!(log.take(), ["token checked", "handler"]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn documents_the_dependency_on_each_route_ahead_of_the_handler() -> TestResult {
    let client = TestClient::start(with_docs(guarded(&Log::default())?)).await?;

    let missing = client
        .get("/agent")
        .header("user-agent", "tests")
        .send()
        .await?;

    #[cfg(feature = "openapi")]
    {
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;
        let names: Vec<&Value> = openapi["paths"]["/agent"]["get"]["parameters"]
            .as_array()
            .ok_or("no parameters")?
            .iter()
            .map(|parameter| &parameter["name"])
            .collect();
        assert_eq!(names, [&json!("x-token"), &json!("user-agent")]);
        assert_eq!(
            openapi["paths"]["/token"]["get"]["parameters"][0]["name"],
            "x-token"
        );
    }
    assert_eq!(missing.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        missing.text()?,
        r#"{"detail":[{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null}]}"#
    );
    client.stop().await;
    Ok(())
}

async fn read_reports() -> &'static str {
    "the reports"
}

#[tokio::test]
async fn a_handler_takes_dependencies_of_its_own_in_the_order_added() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(
        App::new().state(log.clone()).get(
            "/reports",
            read_reports
                .dependency::<Step<'x'>>()
                .status(StatusCode::ACCEPTED)
                .dependency::<Step<'y'>>(),
        )?,
    )
    .await?;

    let response = client.get("/reports").send().await?;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(log.take(), ["x", "y"]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_app_refuses_to_start_with_a_dependency_added_after_a_route() -> TestResult {
    let refused = TestClient::start(
        App::new()
            .state(Log::default())
            .get("/reports", read_reports)?
            .dependency::<Step<'a'>>(),
    )
    .await;

    let Some(ServerError::Startup(error)) = refused.err() else {
        return Err("the app started".into());
    };
    let Some(StartupError::DependencyAfterRoutes { dependency, route }) =
        error.downcast_ref::<StartupError>()
    else {
        return Err(format!("another error: {error}").into());
    };
    assert!(dependency.contains("Step<'a'>"));
    assert_eq!(route, "GET /reports");
    Ok(())
}

#[tokio::test]
async fn the_docs_and_unknown_paths_run_no_app_dependency() -> TestResult {
    let client = TestClient::start(with_docs(
        App::new()
            .dependency::<VerifiedToken>()
            .state(Log::default())
            .get("/reports", read_reports)?,
    ))
    .await?;

    let docs = client.get("/openapi.json").send().await?;
    let missing = client.get("/nowhere").send().await?;
    let reports = client.get("/reports").send().await?;

    assert_eq!(docs.status(), DOCS_STATUS);
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(reports.status(), StatusCode::UNPROCESSABLE_ENTITY);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_router_dependency_needs_its_state_unless_overridden() -> TestResult {
    let router = || {
        Router::new()
            .dependency::<Step<'s'>>()
            .get("/reports", read_reports)
    };
    let refused = TestClient::start(App::new().include_router(router())?).await;
    let overridden = TestClient::start(
        App::new()
            .include_router(router())?
            .dependency_override(|| async { Ok(Step::<'s'>) }),
    )
    .await?;

    let response = overridden.get("/reports").send().await?;

    assert!(matches!(
        refused.err(),
        Some(ServerError::Startup(error)) if matches!(
            error.downcast_ref::<StartupError>(),
            Some(StartupError::MissingState { needed_by, .. }) if needed_by == "GET /reports"
        )
    ));
    assert_eq!(response.text()?, "the reports");
    overridden.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Transaction(Log);

impl Dependency for Transaction {
    type Needs = State<Log>;
    type Rejection = HttpError;
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(State(log): State<Log>) -> Result<Self, HttpError> {
        Ok(Self(Log::clone(&log)))
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        self.0.push(format!("closed {outcome:?}"));
        Ok(())
    }
}

#[tokio::test]
async fn a_route_dependency_closes_after_the_handler_and_when_a_later_one_rejects() -> TestResult {
    let log = Log::default();
    let client = TestClient::start(
        App::new()
            .state(log.clone())
            .dependency::<Transaction>()
            .get("/reports", read_reports)?
            .get("/token", read_reports.dependency::<VerifiedToken>())?,
    )
    .await?;

    client.get("/reports").send().await?;
    let succeeded = log.take();
    client
        .get("/token")
        .header("x-token", "guess")
        .send()
        .await?;
    let failed = log.take();

    assert_eq!(succeeded, ["closed Succeeded"]);
    assert_eq!(failed, ["token checked", "closed Failed"]);
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[websocket("/greeting", dependencies(VerifiedToken))]
async fn greet(socket: WebSocket) {
    if let Ok(mut connection) = socket.accept().await {
        let _ = connection.send_text("hello").await;
    }
}

#[cfg(feature = "websocket")]
async fn greet_by_method(socket: WebSocket) {
    greet(socket).await;
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handshake_runs_its_route_dependencies() -> TestResult {
    let client = TestClient::start(
        App::new()
            .state(Log::default())
            .routes(routes![greet])?
            .websocket("/by-method", greet_by_method.dependency::<VerifiedToken>())?,
    )
    .await?;

    let mut socket = client
        .websocket("/greeting")
        .header("x-token", "secret")
        .connect()
        .await?;
    let greeting = socket.receive_text().await?;
    let refused = client
        .websocket("/by-method")
        .header("x-token", "guess")
        .connect()
        .await;

    assert_eq!(greeting, "hello");
    let Err(TestWebSocketError::Denied(denial)) = refused else {
        return Err("the handshake was accepted".into());
    };
    assert_eq!(denial.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[test]
fn debug_output_names_the_dependencies() {
    let handler: fn() -> Ready<&'static str> = || ready("the reports");
    let guarded = handler.dependency::<VerifiedToken>();
    let router = Router::new().dependency::<VerifiedToken>();

    let token = "integration::route_dependencies::VerifiedToken";
    assert_eq!(
        format!("{:?}", guarded.clone()),
        format!("WithDependency {{ handler: {handler:?}, dependency: {token:?} }}")
    );
    assert!(format!("{router:?}").contains(&format!("dependencies: [{token}]")));
}

// a handler written by hand, which knows nothing of the route's dependencies
struct Plain;

impl Handler<()> for Plain {
    fn describe(&self, description: thermite::RouteDescription) -> thermite::RouteDescription {
        description
    }

    fn require(_: &mut thermite::Requirements) {}

    async fn call(&self, _: thermite::Request, _: thermite::Arguments) -> thermite::Response {
        thermite::IntoResponse::into_response("unguarded")
    }
}

#[tokio::test]
async fn a_handler_written_by_hand_is_guarded_too() -> TestResult {
    let client = TestClient::start(
        App::new().state(Log::default()).include_router(
            Router::new()
                .dependency::<VerifiedToken>()
                .get("/plain", Plain),
        )?,
    )
    .await?;

    let refused = client
        .get("/plain")
        .header("x-token", "guess")
        .send()
        .await?;
    let allowed = client
        .get("/plain")
        .header("x-token", "secret")
        .send()
        .await?;

    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(allowed.text()?, "unguarded");
    client.stop().await;
    Ok(())
}
