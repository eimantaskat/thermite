// resources are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::convert::Infallible;
use std::future::pending;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use thermite::{
    App, BackgroundTasks, RequestInfo, Resource, ServerError, ServerSetting, State, StatusCode,
    TestClient, TestRequestError, TrustedProxies,
};

use crate::support::TestResult;

async fn url_and_scheme(request: RequestInfo) -> String {
    format!("{} {}", request.url(), request.scheme())
}

#[tokio::test]
async fn sends_requests_to_the_base_url_and_absolute_urls_as_given() -> TestResult {
    let app = App::new()
        .get("/api/items", url_and_scheme)?
        .get("/items", url_and_scheme)?;
    let client = TestClient::start(app)
        .await?
        .with_base_url("https://example.com:8443/api/");

    let based = client.get("/items?q=1").send().await?;
    let absolute = client.get("http://other.test/items").send().await?;

    assert_eq!(
        based.text()?,
        "https://example.com:8443/api/items?q=1 https"
    );
    assert_eq!(absolute.text()?, "http://other.test/items http");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_invalid_base_url_fails_each_request() -> TestResult {
    let client = TestClient::start(App::new())
        .await?
        .with_base_url("ftp://example.com");

    let error = client.get("/").send().await.err();

    let Some(TestRequestError::BaseUrl(error)) = error else {
        return Err("the request was sent".into());
    };
    assert_eq!(error.url(), "ftp://example.com");
    assert_eq!(
        error.to_string(),
        "the base URL `ftp://example.com` must be an http or https URL without a query"
    );
    client.stop().await;
    Ok(())
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<&'static str>>>);

impl Events {
    fn record(&self, event: &'static str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }

    fn recorded(&self) -> Vec<&'static str> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

struct Recorder {
    events: Events,
}

impl Resource for Recorder {
    type Needs = State<Events>;
    type Error = Infallible;

    async fn start(State(events): State<Events>) -> Result<Self, Infallible> {
        events.record("start");
        Ok(Self {
            events: Events::clone(&events),
        })
    }

    async fn stop(&self) {
        self.events.record("stop");
    }
}

fn recorded_app(events: &Events) -> Result<App, Box<dyn std::error::Error>> {
    Ok(App::new()
        .state(events.clone())
        .get("/", |State(recorder): State<Recorder>| async move {
            recorder.events.record("request");
        })?
        .resource::<Recorder>())
}

#[tokio::test]
async fn run_answers_what_the_test_returns_and_stops_the_app() -> TestResult {
    let events = Events::default();

    let status = TestClient::start(recorded_app(&events)?)
        .await?
        .run(async |client| -> Result<StatusCode, TestRequestError> {
            Ok(client.get("/").send().await?.status())
        })
        .await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(events.recorded(), ["start", "request", "stop"]);
    Ok(())
}

// a failed assertion is what the test below is about
#[allow(clippy::panic)]
fn fail_assertion() {
    panic!("assertion failed");
}

#[tokio::test]
async fn run_stops_the_app_when_the_test_panics_then_panics_with_it() -> TestResult {
    let events = Events::default();
    let client = TestClient::start(recorded_app(&events)?).await?;

    let outcome = tokio::spawn(client.run(async |_| fail_assertion())).await;

    let Err(error) = outcome else {
        return Err("the panic did not reach the test".into());
    };
    assert_eq!(
        error.into_panic().downcast_ref::<&str>(),
        Some(&"assertion failed")
    );
    assert_eq!(events.recorded(), ["start", "stop"]);
    Ok(())
}

async fn never_answers() -> &'static str {
    pending().await
}

#[tokio::test]
async fn answers_503_for_a_handler_past_the_request_timeout() -> TestResult {
    let app = App::new().get("/never", never_answers)?;
    let client = TestClient::start(app)
        .await?
        .with_request_timeout(Duration::from_millis(50))?;

    let response = client.get("/never").send().await?;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.text()?, r#"{"detail":"Service Unavailable"}"#);
    client.stop().await;
    Ok(())
}

async fn adds_an_endless_task(tasks: BackgroundTasks) -> Result<&'static str, thermite::Error> {
    tasks.add(pending())?;
    Ok("ok")
}

#[tokio::test]
async fn returns_once_the_background_task_timeout_drops_an_endless_task() -> TestResult {
    let app = App::new().get("/task", adds_an_endless_task)?;
    let client = TestClient::start(app)
        .await?
        .with_background_task_timeout(Duration::from_millis(50))?;

    let response =
        tokio::time::timeout(Duration::from_secs(5), client.get("/task").send()).await??;

    assert_eq!(response.text()?, "ok");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_a_zero_request_body_read_or_background_task_timeout() -> TestResult {
    let request = TestClient::start(App::new())
        .await?
        .with_request_timeout(Duration::ZERO);
    let tasks = TestClient::start(App::new())
        .await?
        .with_background_task_timeout(Duration::ZERO);
    let body = TestClient::start(App::new())
        .await?
        .with_body_read_timeout(Duration::ZERO);
    let body_off = TestClient::start(App::new())
        .await?
        .with_body_read_timeout(None);

    assert!(matches!(
        body.err(),
        Some(ServerError::TimeoutOutOfRange {
            setting: ServerSetting::BodyReadTimeout,
            ..
        })
    ));
    assert!(body_off.is_ok());
    assert!(matches!(
        request.err(),
        Some(ServerError::TimeoutOutOfRange {
            setting: ServerSetting::RequestTimeout,
            ..
        })
    ));
    assert!(matches!(
        tasks.err(),
        Some(ServerError::TimeoutOutOfRange {
            setting: ServerSetting::BackgroundTaskTimeout,
            ..
        })
    ));
    Ok(())
}

#[tokio::test]
async fn believes_forwarded_headers_only_from_trusted_proxies() -> TestResult {
    let app = || App::new().get("/items", url_and_scheme);
    let trusting = TestClient::start(app()?)
        .await?
        .with_trusted_proxies(TrustedProxies::new(["127.0.0.1"])?)?;
    let untrusting = TestClient::start(app()?).await?;

    let believed = trusting
        .get("http://example.com/items")
        .header("x-forwarded-proto", "https")
        .send()
        .await?;
    let ignored = untrusting
        .get("http://example.com/items")
        .header("x-forwarded-proto", "https")
        .send()
        .await?;

    assert_eq!(believed.text()?, "https://example.com/items https");
    assert_eq!(ignored.text()?, "http://example.com/items http");
    trusting.stop().await;
    untrusting.stop().await;
    Ok(())
}
