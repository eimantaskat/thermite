#![allow(clippy::expect_used)]
use std::convert::Infallible;
use std::error::Error;
use std::future::{Future, pending, ready};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http::header::{DATE, TRANSFER_ENCODING};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use thermite_core::{
    BackgroundTasks, Body, BodyReading, InProcessServer, Request, RequestHandler, RequestIds,
    Response, ServerError, ServerSetting, TrustedProxies, attach_background_tasks,
};

use crate::support::{Events, RunningServer, TEST_TIMEOUT, TestResult, text_response};

// what the wire shows of a response, apart from the date hyper adds
#[derive(Debug, PartialEq)]
struct Seen {
    status: StatusCode,
    headers: Vec<(String, HeaderValue)>,
    body: Bytes,
}

impl Seen {
    fn new(status: StatusCode, headers: &HeaderMap, body: Bytes) -> Self {
        let mut headers: Vec<_> = headers
            .iter()
            .filter(|(name, _)| **name != DATE)
            .map(|(name, value)| (name.as_str().to_owned(), value.clone()))
            .collect();
        headers.sort_by(|left, right| left.0.cmp(&right.0));
        Self {
            status,
            headers,
            body,
        }
    }
}

// a handler that panics is part of what the server must answer like
#[allow(clippy::panic)]
fn respond(path: &str) -> Response {
    match path {
        "/created" => {
            let mut response = text_response(StatusCode::CREATED, "created");
            response
                .headers_mut()
                .insert("x-thermite", HeaderValue::from_static("hot"));
            response
        }
        "/no-content" => text_response(StatusCode::NO_CONTENT, "dropped"),
        "/not-modified" => text_response(StatusCode::NOT_MODIFIED, "dropped"),
        "/panic" => panic!("handler failed"),
        "/streamed" => streamed(StatusCode::OK),
        "/streamed-no-content" => streamed(StatusCode::NO_CONTENT),
        "/streamed-not-modified" => streamed(StatusCode::NOT_MODIFIED),
        "/chunked-whole" => chunked(text_response(StatusCode::OK, "whole")),
        "/chunked-stream" => chunked(streamed(StatusCode::OK)),
        _ => text_response(StatusCode::OK, ""),
    }
}

fn streamed(status: StatusCode) -> Response {
    let chunks = stream::iter(["one", "two"].map(Ok::<_, Infallible>));
    let mut response = Response::new(Body::from_stream(chunks));
    *response.status_mut() = status;
    response
}

fn chunked(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
    response
}

// long enough for a handler that never answers to be cut off, short enough to keep the test quick
const REQUEST_TIMEOUT: Duration = Duration::from_millis(50);

struct AnsweringByPath;

impl RequestHandler for AnsweringByPath {
    fn call(self: &Arc<Self>, request: Request) -> impl Future<Output = Response> + Send + 'static {
        let path = request.uri().path();
        let response = (path != "/never").then(|| respond(path));
        async move {
            match response {
                Some(response) => response,
                None => pending().await,
            }
        }
    }

    fn body_reading(&self, head: &http::request::Parts) -> BodyReading {
        match head.uri.path() {
            "/larger" => BodyReading::default().with_limit(8),
            "/smaller" => BodyReading::default().with_limit(2),
            _ => BodyReading::default(),
        }
    }
}

// the peer both servers see, a test client's in process
fn loopback() -> TrustedProxies {
    TrustedProxies::new(["127.0.0.1"]).expect("an address")
}

// each request brings an ID of its own, so a server trusting them echoes the same ones in either
fn request_id(index: usize) -> String {
    format!("request-{index}")
}

async fn over_the_wire(
    requests: &[(Method, &str, &'static str)],
    ids: Option<RequestIds>,
) -> Result<Vec<Seen>, Box<dyn Error>> {
    let server = RunningServer::start_configured(
        |server| {
            let server = server
                .with_body_limit(4)
                .with_request_timeout(REQUEST_TIMEOUT);
            match ids {
                Some(ids) => server
                    .with_trusted_proxies(loopback())
                    .with_request_ids(ids),
                None => server,
            }
        },
        AnsweringByPath,
    )
    .await?;
    let client = reqwest::Client::new();
    let mut seen = Vec::new();
    for (index, (method, path, body)) in requests.iter().enumerate() {
        let response = client
            .request(method.clone(), server.url(path))
            .header("x-request-id", request_id(index))
            .body(*body)
            .send()
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        seen.push(Seen::new(status, &headers, response.bytes().await?));
    }
    server.stop().await?;
    Ok(seen)
}

async fn in_process(
    requests: &[(Method, &str, &'static str)],
    ids: Option<RequestIds>,
) -> Result<Vec<Seen>, Box<dyn Error>> {
    let mut server = InProcessServer::start(AnsweringByPath)
        .await?
        .with_body_limit(4)
        .with_request_timeout(REQUEST_TIMEOUT)?
        .catch_panics();
    if let Some(ids) = ids {
        server = server
            .with_trusted_proxies(loopback())?
            .with_request_ids(ids)?;
    }
    let mut seen = Vec::new();
    for (index, (method, path, body)) in requests.iter().enumerate() {
        let request = http::Request::builder()
            .method(method.clone())
            .uri(*path)
            .header("x-request-id", request_id(index))
            .body(Bytes::from_static(body.as_bytes()))?;
        let (parts, body) = server.send(request).await?.into_parts();
        seen.push(Seen::new(parts.status, &parts.headers, body));
    }
    server.stop().await;
    Ok(seen)
}

#[tokio::test]
async fn answers_in_process_as_the_server_does_over_the_wire() -> TestResult {
    let requests = [
        (Method::GET, "/created", ""),
        (Method::HEAD, "/created", ""),
        (Method::GET, "/empty", ""),
        (Method::GET, "/no-content", ""),
        (Method::GET, "/not-modified", ""),
        (Method::POST, "/created", "abcde"),
        (Method::POST, "/larger", "abcdefgh"),
        (Method::POST, "/larger", "abcdefghi"),
        (Method::POST, "/smaller", "ab"),
        (Method::POST, "/smaller", "abc"),
        (Method::GET, "/panic", ""),
        (Method::GET, "/streamed", ""),
        (Method::HEAD, "/streamed", ""),
        (Method::GET, "/streamed-no-content", ""),
        (Method::GET, "/streamed-not-modified", ""),
        (Method::GET, "/chunked-whole", ""),
        (Method::HEAD, "/chunked-whole", ""),
        (Method::GET, "/chunked-stream", ""),
        (Method::HEAD, "/chunked-stream", ""),
        (Method::GET, "/never", ""),
        (Method::POST, "/never", "abc"),
    ];

    assert_eq!(
        in_process(&requests, None).await?,
        over_the_wire(&requests, None).await?
    );
    Ok(())
}

#[tokio::test]
async fn gives_request_ids_in_process_as_the_server_does_over_the_wire() -> TestResult {
    let requests = [
        (Method::GET, "/created", ""),
        (Method::HEAD, "/created", ""),
        (Method::GET, "/no-content", ""),
        (Method::POST, "/created", "abcde"),
        (Method::GET, "/panic", ""),
        (Method::GET, "/streamed", ""),
        (Method::GET, "/never", ""),
    ];
    let ids = || Some(RequestIds::new().trust_incoming());

    let seen = in_process(&requests, ids()).await?;

    assert_eq!(seen, over_the_wire(&requests, ids()).await?);
    for (index, seen) in seen.iter().enumerate() {
        let echoed = seen
            .headers
            .iter()
            .find(|(name, _)| name == "x-request-id")
            .map(|(_, value)| value.clone());
        assert_eq!(echoed, Some(HeaderValue::try_from(request_id(index))?));
    }
    Ok(())
}

#[tokio::test]
async fn a_panic_reaches_the_caller_unless_caught() -> TestResult {
    let server = Arc::new(InProcessServer::start(AnsweringByPath).await?);
    let request = http::Request::builder().uri("/panic").body(Bytes::new())?;

    let outcome = tokio::spawn({
        let server = Arc::clone(&server);
        async move { server.send(request).await }
    })
    .await;

    let Err(error) = outcome else {
        return Err("the panic did not reach the caller".into());
    };
    assert_eq!(
        error.into_panic().downcast_ref::<&str>(),
        Some(&"handler failed")
    );
    Ok(())
}

struct Lifecycle {
    events: Events,
    starts: Result<(), &'static str>,
}

impl RequestHandler for Lifecycle {
    fn call(self: &Arc<Self>, _: Request) -> impl Future<Output = Response> + Send + 'static {
        self.events.record("request");
        ready(text_response(StatusCode::OK, ""))
    }

    fn startup(&self) -> impl Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send {
        self.events.record("startup");
        ready(self.starts.map_err(Into::into))
    }

    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        self.events.record("shutdown");
        ready(())
    }
}

#[tokio::test]
async fn starts_the_handler_when_started_and_shuts_it_down_when_stopped() -> TestResult {
    let events = Events::default();
    let server = InProcessServer::start(Lifecycle {
        events: events.clone(),
        starts: Ok(()),
    })
    .await?;

    server.send(Request::default()).await?;
    server.stop().await;

    assert_eq!(events.recorded(), ["startup", "request", "shutdown"]);
    Ok(())
}

#[tokio::test]
async fn reports_a_handler_that_fails_to_start() -> TestResult {
    let events = Events::default();

    let outcome = InProcessServer::start(Lifecycle {
        events: events.clone(),
        starts: Err("no database"),
    })
    .await;

    let Some(error) = outcome.err() else {
        return Err("the handler started".into());
    };
    assert!(matches!(error, ServerError::Startup(_)));
    assert_eq!(
        error.source().map(ToString::to_string).as_deref(),
        Some("no database")
    );
    assert_eq!(events.recorded(), ["startup"]);
    Ok(())
}

#[tokio::test]
async fn reads_an_absolute_uri_as_the_scheme_host_and_path_a_proxy_passes_on() -> TestResult {
    let echo = |request: Request| {
        let seen = format!(
            "{} {} {}",
            thermite_core::request_url(&request),
            request.uri(),
            thermite_core::base_url(&request)
        );
        ready(Response::new(Body::from(seen)))
    };
    let server = InProcessServer::start(echo).await?;

    let mut answers = Vec::new();
    for (uri, host) in [
        ("https://example.com:8443/items?q=1", None),
        ("http://example.com", None),
        ("wss://example.com/rooms", None),
        ("https://example.com/items", Some("other.test")),
        ("/items", None),
    ] {
        let mut request = http::Request::builder().uri(uri);
        if let Some(host) = host {
            request = request.header("host", host);
        }
        let body = server.send(request.body(Bytes::new())?).await?.into_body();
        answers.push(String::from_utf8(body.to_vec())?);
    }
    server.stop().await;

    assert_eq!(
        answers,
        [
            "https://example.com:8443/items?q=1 /items?q=1 https://example.com:8443/",
            "http://example.com/ / http://example.com/",
            "https://example.com/rooms /rooms https://example.com/",
            "https://other.test/items /items https://other.test/",
            "http://127.0.0.1/items /items http://127.0.0.1/",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn answers_with_the_app_however_long_it_takes_when_the_request_timeout_is_off() -> TestResult
{
    let slow = |_request: Request| async {
        tokio::time::sleep(REQUEST_TIMEOUT * 3).await;
        Response::new(Body::from("answered"))
    };
    let server = InProcessServer::start(slow)
        .await?
        .with_request_timeout(None)?;

    let response = server.send(Request::default()).await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body(), "answered");
    Ok(())
}

// the second task runs only if the first, which never ends, is not dropped
fn adding_an_endless_task(
    events: &Events,
) -> impl Fn(Request) -> std::future::Ready<Response> + Send + Sync + 'static {
    let events = events.clone();
    move |_request: Request| {
        let tasks = BackgroundTasks::new();
        let after = events.clone();
        tasks
            .add(pending())
            .expect("a list not yet finished takes every task");
        tasks
            .add(async move { after.record("after the endless task") })
            .expect("a list not yet finished takes every task");
        let mut response = Response::new(Body::from("ok"));
        attach_background_tasks(&mut response, tasks);
        ready(response)
    }
}

#[tokio::test]
async fn drops_the_tasks_left_past_the_background_task_timeout() -> TestResult {
    let events = Events::default();
    let server = InProcessServer::start(adding_an_endless_task(&events))
        .await?
        .with_background_task_timeout(Duration::from_millis(100))?;

    let sent = tokio::time::timeout(TEST_TIMEOUT, server.send(Request::default())).await??;

    assert_eq!(sent.body(), "ok");
    assert_eq!(events.recorded(), Vec::<&str>::new());
    Ok(())
}

#[tokio::test]
async fn refuses_a_zero_timeout_or_one_past_the_longest() -> TestResult {
    let longest = Duration::from_hours(365 * 24);
    for refused in [Duration::ZERO, longest + Duration::from_nanos(1)] {
        let request = InProcessServer::start(AnsweringByPath)
            .await?
            .with_request_timeout(refused);
        let tasks = InProcessServer::start(AnsweringByPath)
            .await?
            .with_background_task_timeout(refused);

        for (outcome, named) in [
            (request.err(), ServerSetting::RequestTimeout),
            (tasks.err(), ServerSetting::BackgroundTaskTimeout),
        ] {
            assert!(
                matches!(
                    outcome,
                    Some(ServerError::TimeoutOutOfRange { setting, timeout, .. })
                        if setting == named && timeout == refused
                ),
                "{outcome:?}"
            );
        }
    }
    InProcessServer::start(AnsweringByPath)
        .await?
        .with_request_timeout(longest)?
        .with_background_task_timeout(longest)?;
    Ok(())
}
