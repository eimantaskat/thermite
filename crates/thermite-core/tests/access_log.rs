// a test binary of its own: while one subscriber is registered, tracing caches whether a log call
// is wanted from whichever thread reaches it first, which in a shared binary is another test's
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::error::Error;
use std::fmt::Debug;
use std::future::ready;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::header::CONTENT_LENGTH;
use http::{HeaderValue, StatusCode};
#[cfg(feature = "multipart")]
use thermite_core::{Arguments, RouteDescription, Router, Schema};
use thermite_core::{
    BackgroundTasks, Body, BodyReading, BoxError, Request, RequestHandler, RequestIds, Response,
    Server, attach_background_tasks,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

type Fields = BTreeMap<&'static str, String>;

type TestResult = Result<(), Box<dyn Error>>;

// only bounds a test that would otherwise hang, so it fails instead
const TEST_TIMEOUT: Duration = Duration::from_secs(10);

// records the fields of every access event, with those of the span it is in; tracing-subscriber would do this, but is a dependency
#[derive(Clone, Default)]
struct AccessEvents {
    recorded: Arc<Mutex<Vec<Fields>>>,
    added: Arc<Notify>,
    // each span's fields, its ID one past its index
    spans: Arc<Mutex<Vec<Fields>>>,
    entered: Arc<Mutex<Vec<Id>>>,
}

impl AccessEvents {
    fn recorded(&self) -> Vec<Fields> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn wait_for(&self, count: usize) -> Result<Vec<Fields>, Box<dyn Error>> {
        let waiting = async {
            loop {
                let recorded = self.recorded();
                if recorded.len() >= count {
                    return recorded;
                }
                self.added.notified().await;
            }
        };
        tokio::time::timeout(TEST_TIMEOUT, waiting)
            .await
            .map_err(|_| {
                format!(
                    "waited for {count} access events, got {:?}",
                    self.recorded()
                )
                .into()
            })
    }
}

struct FieldText<'fields>(&'fields mut Fields);

impl Visit for FieldText<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }
}

// the access log, the request's span, the replacing of a request ID and what a handler logs
const TARGETS: [&str; 4] = [
    "thermite::access",
    "thermite::request",
    "thermite_core::server::request_id",
    "app",
];

impl Subscriber for AccessEvents {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        TARGETS.contains(&metadata.target())
    }

    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let mut fields = Fields::new();
        attributes.record(&mut FieldText(&mut fields));
        let mut spans = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        spans.push(fields);
        Id::from_u64(spans.len() as u64)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::new();
        fields.insert("level", event.metadata().level().to_string());
        fields.insert("target", event.metadata().target().to_owned());
        let parent = match event.parent() {
            Some(parent) => Some(parent.clone()),
            None if event.is_contextual() => self
                .entered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .last()
                .cloned(),
            None => None,
        };
        if let Some(parent) = parent {
            let spans = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
            let index = usize::try_from(parent.into_u64()).expect("a span index") - 1;
            fields.extend(spans[index].clone());
        }
        event.record(&mut FieldText(&mut fields));
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(fields);
        self.added.notify_one();
    }

    fn enter(&self, span: &Id) {
        self.entered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(span.clone());
    }

    fn exit(&self, _: &Id) {
        self.entered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
    }
}

async fn send_raw(address: SocketAddr, request: &[u8]) -> std::io::Result<()> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request).await?;
    stream.shutdown().await?;
    stream.read_to_end(&mut Vec::new()).await?;
    Ok(())
}

// the request asks to close, so the server ends the connection once it has answered
async fn ask(address: SocketAddr, request: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request).await?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    Ok(answer)
}

// reads until the answer so far contains `expected`, and returns what was read
async fn read_until(stream: &mut TcpStream, expected: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut answer = Vec::new();
    let mut chunk = [0; 1024];
    while !answer
        .windows(expected.len())
        .any(|window| window == expected)
    {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        answer.extend_from_slice(&chunk[..read]);
    }
    Ok(answer)
}

fn shown<const N: usize>(recorded: &[Fields], names: [&str; N]) -> Vec<[String; N]> {
    recorded
        .iter()
        .map(|fields| names.map(|name| fields.get(name).cloned().unwrap_or_default()))
        .collect()
}

// the subscriber is the test thread's default, and a current-thread runtime runs the server there too
#[tokio::test(flavor = "current_thread")]
async fn logs_one_event_per_request_with_its_fields() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = |request: Request| async move {
        assert_ne!(request.uri().path(), "/panic", "handler failed");
        Response::default()
    };
    let task = tokio::spawn(server.serve(handler));
    let url = |path: &str| format!("http://{address}{path}");

    reqwest::get(url("/items?limit=5")).await?;
    let failed = reqwest::get(url("/panic")).await?;
    send_raw(
        address,
        b"POST /upload HTTP/1.0\r\ncontent-length: 10\r\n\r\nabc",
    )
    .await?;
    let recorded = events.wait_for(3).await?;
    task.abort();

    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        shown(
            &recorded,
            [
                "level", "message", "method", "path", "version", "status", "complete"
            ]
        ),
        [
            [
                "INFO",
                "request",
                "GET",
                "/items?limit=5",
                "HTTP/1.1",
                "200",
                "true"
            ],
            [
                "INFO", "request", "GET", "/panic", "HTTP/1.1", "500", "true"
            ],
            [
                "INFO", "request", "POST", "/upload", "HTTP/1.0", "400", "true"
            ],
        ]
        .map(|fields| fields.map(String::from))
    );
    for fields in &recorded {
        assert!(fields["client"].starts_with("127.0.0.1:"), "{fields:?}");
        assert!(fields["duration_ms"].parse::<f64>()? >= 0.0, "{fields:?}");
        assert!(!fields.contains_key("request_id"), "{fields:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_each_request_inside_a_span_holding_its_id() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_body_limit(4)
        .with_trusted_proxies(thermite_core::TrustedProxies::any())
        .with_request_ids(RequestIds::new().trust_incoming());
    let address = server.local_address()?;
    let handler = |request: Request| async move {
        assert_ne!(request.uri().path(), "/panic", "handler failed");
        tracing::info!(target: "app", "handling");
        Response::default()
    };
    let task = tokio::spawn(server.serve(handler));
    let client = reqwest::Client::new();
    let url = |path: &str| format!("http://{address}{path}");

    let answered = client
        .get(url("/items"))
        .header("x-request-id", "first")
        .send()
        .await?;
    let too_large = client
        .post(url("/upload"))
        .header("x-request-id", "large")
        .body("abcde")
        .send()
        .await?;
    let panicked = client
        .get(url("/panic"))
        .header("x-request-id", "panic")
        .send()
        .await?;
    let made = client
        .get(url("/made"))
        .header("x-request-id", "not plain")
        .send()
        .await?;
    let recorded = events.wait_for(7).await?;
    task.abort();

    assert_eq!(answered.headers()["x-request-id"], "first");
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(too_large.headers()["x-request-id"], "large");
    assert_eq!(panicked.headers()["x-request-id"], "panic");
    let made_id = made.headers()["x-request-id"].to_str()?;
    assert_eq!(
        shown(
            &recorded,
            ["target", "message", "path", "status", "request_id"]
        ),
        [
            ["app", "handling", "", "", "first"],
            ["thermite::access", "request", "/items", "200", "first"],
            ["thermite::access", "request", "/upload", "413", "large"],
            ["thermite::access", "request", "/panic", "500", "panic"],
            [
                "thermite_core::server::request_id",
                "replacing an incoming request ID that did not come from a trusted proxy, is not short and plain, or was sent twice",
                "",
                "",
                made_id
            ],
            ["app", "handling", "", "", made_id],
            ["thermite::access", "request", "/made", "200", made_id],
        ]
        .map(|fields| fields.map(String::from))
    );
    Ok(())
}

fn sorted_by_message(mut recorded: Vec<Fields>) -> Vec<Fields> {
    recorded.sort_by(|left, right| left.get("message").cmp(&right.get("message")));
    recorded
}

#[tokio::test(flavor = "current_thread")]
async fn streams_the_body_and_runs_the_tasks_inside_the_requests_span() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_request_ids(RequestIds::new());
    let address = server.local_address()?;
    let handler = |_request: Request| {
        let chunks = stream::once(async {
            tracing::info!(target: "app", "streaming");
            Ok::<_, Infallible>(Bytes::from_static(b"chunk"))
        });
        let mut response = Response::new(Body::from_stream(chunks));
        let tasks = BackgroundTasks::new();
        tasks
            .add(async { tracing::info!(target: "app", "task") })
            .expect("a list not yet finished takes every task");
        attach_background_tasks(&mut response, tasks);
        ready(response)
    };
    let task = tokio::spawn(server.serve(handler));

    let response = reqwest::get(format!("http://{address}/feed")).await?;
    let id = response.headers()["x-request-id"].to_str()?.to_owned();
    response.bytes().await?;
    let recorded = sorted_by_message(events.wait_for(3).await?);
    task.abort();

    assert_eq!(
        shown(&recorded, ["target", "message", "request_id"]),
        [
            ["thermite::access", "request", id.as_str()],
            ["app", "streaming", id.as_str()],
            ["app", "task", id.as_str()],
        ]
        .map(|fields| fields.map(String::from))
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn times_a_streamed_response_to_its_last_chunk() -> TestResult {
    const HELD_FOR: Duration = Duration::from_millis(50);
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let release = Arc::new(Notify::new());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let released = Arc::clone(&release);
    let handler = move |_request: Request| {
        let released = Arc::clone(&released);
        let last = stream::once(async move {
            released.notified().await;
            Ok::<_, Infallible>(Bytes::from_static(b"last"))
        });
        let chunks = stream::once(ready(Ok(Bytes::from_static(b"first")))).chain(last);
        ready(Response::new(Body::from_stream(chunks)))
    };
    let task = tokio::spawn(server.serve(handler));

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /feed HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    read_until(&mut stream, b"first").await?;
    let unlogged_while_streaming = events.recorded().is_empty();
    tokio::time::sleep(HELD_FOR).await;
    release.notify_one();
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await?;
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert!(unlogged_while_streaming, "logged before the last chunk");
    assert!(rest.windows(4).any(|window| window == b"last"));
    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/feed", "200", "true"].map(String::from)]
    );
    let duration_ms: f64 = recorded[0]["duration_ms"].parse()?;
    assert!(
        duration_ms >= HELD_FOR.as_secs_f64() * 1000.0,
        "{duration_ms}"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_stream_the_client_leaves_as_incomplete() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = |_request: Request| {
        let endless =
            stream::repeat_with(|| Ok::<_, Infallible>(Bytes::from(vec![b'a'; 16 * 1024])));
        ready(Response::new(Body::from_stream(endless)))
    };
    let task = tokio::spawn(server.serve(handler));

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /endless HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    read_until(&mut stream, b"aaaa").await?;
    drop(stream);
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/endless", "200", "false"].map(String::from)]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_stream_that_fails_as_incomplete() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = |_request: Request| {
        let chunks = stream::iter([
            Ok(Bytes::from_static(b"first")),
            Err(BoxError::from("the feed broke")),
        ]);
        ready(Response::new(Body::from_stream(chunks)))
    };
    let task = tokio::spawn(server.serve(handler));

    // the connection closes on the failure, possibly before the head is flushed
    ask(
        address,
        b"GET /broken HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/broken", "200", "false"].map(String::from)]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_response_without_a_body_as_complete() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = |request: Request| {
        let chunks = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"unsent"))]);
        let mut response = Response::new(Body::from_stream(chunks));
        *response.status_mut() = match request.uri().path() {
            "/gone" => StatusCode::NO_CONTENT,
            "/same" => StatusCode::NOT_MODIFIED,
            _ => StatusCode::OK,
        };
        ready(response)
    };
    let task = tokio::spawn(server.serve(handler));

    let head = ask(
        address,
        b"HEAD /feed HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let no_content = ask(
        address,
        b"GET /gone HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let not_modified = ask(
        address,
        b"GET /same HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let recorded = events.wait_for(3).await?;
    task.abort();

    assert!(head.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(no_content.starts_with(b"HTTP/1.1 204 No Content\r\n"));
    assert!(not_modified.starts_with(b"HTTP/1.1 304 Not Modified\r\n"));
    for answer in [head, no_content, not_modified] {
        assert!(!answer.ends_with(b"unsent"));
    }
    assert_eq!(
        shown(&recorded, ["method", "status", "complete"]),
        [
            ["HEAD", "200", "true"].map(String::from),
            ["GET", "204", "true"].map(String::from),
            ["GET", "304", "true"].map(String::from)
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_stream_with_a_content_length_as_complete() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = |_request: Request| {
        let chunks = stream::iter(["ab", "cd", "ef"].map(Ok::<_, Infallible>));
        let mut response = Response::new(Body::from_stream(chunks));
        response
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from_static("6"));
        ready(response)
    };
    let task = tokio::spawn(server.serve(handler));

    let answer = ask(
        address,
        b"GET /sized HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert!(answer.ends_with(b"\r\n\r\nabcdef"));
    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/sized", "200", "true"].map(String::from)]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_each_request_on_a_kept_alive_connection() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let task = tokio::spawn(server.serve(|_request: Request| async { Response::new("ok".into()) }));

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /first HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    read_until(&mut stream, b"\r\n\r\nok").await?;
    stream
        .write_all(b"GET /second HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    stream.read_to_end(&mut Vec::new()).await?;
    let recorded = events.wait_for(2).await?;
    task.abort();

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [
            ["/first", "200", "true"].map(String::from),
            ["/second", "200", "true"].map(String::from)
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_request_cut_off_before_its_response_without_a_status() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let entered = Arc::new(Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler = move |_request: Request| {
        let entered = Arc::clone(&handler_entered);
        async move {
            entered.notify_one();
            std::future::pending::<Response>().await
        }
    };
    let task = tokio::spawn(server.serve(handler));

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /slow HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    tokio::time::timeout(TEST_TIMEOUT, entered.notified()).await?;
    drop(stream);
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert_eq!(recorded.len(), 1);
    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/slow", "", "false"].map(String::from)]
    );
    assert!(recorded[0]["duration_ms"].parse::<f64>()? >= 0.0);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_stream_the_shutdown_cuts_off_as_incomplete() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_shutdown_timeout(Duration::from_millis(50));
    let address = server.local_address()?;
    let shutdown = Arc::new(Notify::new());
    let requested = Arc::clone(&shutdown);
    let handler = |_request: Request| {
        let chunks = stream::once(ready(Ok::<_, Infallible>(Bytes::from_static(b"first"))))
            .chain(stream::pending());
        ready(Response::new(Body::from_stream(chunks)))
    };
    let serving = tokio::spawn(server.serve_with_shutdown(handler, move || {
        let requested = Arc::clone(&requested);
        async move { requested.notified().await }
    }));

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /feed HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    read_until(&mut stream, b"first").await?;
    shutdown.notify_one();
    tokio::time::timeout(TEST_TIMEOUT, serving).await???;
    let recorded = events.wait_for(1).await?;

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/feed", "200", "false"].map(String::from)]
    );
    Ok(())
}

#[cfg(feature = "static-files")]
#[tokio::test(flavor = "current_thread")]
async fn logs_a_file_sent_whole_as_complete() -> TestResult {
    use thermite_core::FileResponse;

    const SIZE: usize = 512 * 1024;
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let directory = Directory::new("file")?;
    let path = directory.0.join("large.bin");
    std::fs::write(&path, vec![b'a'; SIZE])?;
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let handler = move |request: Request| {
        let path = path.clone();
        async move { FileResponse::new(path).respond(&request).await }
    };
    let task = tokio::spawn(server.serve(handler));

    let answer = ask(
        address,
        b"GET /large.bin HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert!(answer.ends_with(&[b'a'; 1024]));
    assert!(answer.len() > SIZE);
    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/large.bin", "200", "true"].map(String::from)]
    );
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test(flavor = "current_thread")]
async fn logs_a_websocket_upgrade_once_as_complete() -> TestResult {
    use http::Method;
    use thermite_core::{Arguments, CloseCode, RouteDescription, Router, WebSocket};

    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws"),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            if let Ok(mut connection) = socket.accept().await {
                let _ = connection.close(CloseCode::NORMAL, "done").await;
            }
        },
    )?;
    let server = Server::bind("127.0.0.1:0").await?;
    let address = server.local_address()?;
    let task = tokio::spawn(server.serve(router));

    let stream = TcpStream::connect(address).await?;
    let (mut socket, response) =
        tokio_tungstenite::client_async(format!("ws://{address}/ws"), stream).await?;
    while let Some(message) = tokio::time::timeout(TEST_TIMEOUT, socket.next()).await? {
        message?;
    }
    let recorded = events.wait_for(1).await?;
    task.abort();

    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [["/ws", "101", "true"].map(String::from)]
    );
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test(flavor = "current_thread")]
async fn runs_a_websocket_inside_the_span_of_its_handshake() -> TestResult {
    use http::Method;
    use thermite_core::{Arguments, CloseCode, RouteDescription, Router, WebSocket};

    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws"),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            if let Ok(mut connection) = socket.accept().await {
                tracing::info!(target: "app", "accepted");
                let _ = connection.close(CloseCode::NORMAL, "done").await;
            }
        },
    )?;
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_request_ids(RequestIds::new());
    let address = server.local_address()?;
    let task = tokio::spawn(server.serve(router));

    let stream = TcpStream::connect(address).await?;
    let (mut socket, response) =
        tokio_tungstenite::client_async(format!("ws://{address}/ws"), stream).await?;
    while let Some(message) = tokio::time::timeout(TEST_TIMEOUT, socket.next()).await? {
        message?;
    }
    let recorded = sorted_by_message(events.wait_for(2).await?);
    task.abort();

    let id = response.headers()["x-request-id"].to_str()?;
    assert_eq!(
        shown(&recorded, ["message", "request_id"]),
        [["accepted", id], ["request", id]].map(|fields| fields.map(String::from))
    );
    Ok(())
}

// a directory of the test's own, removed with whatever is left in it
#[cfg(any(unix, feature = "static-files"))]
struct Directory(std::path::PathBuf);

#[cfg(any(unix, feature = "static-files"))]
impl Directory {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        let directory = Self(std::env::temp_dir().join(format!(
            "thermite-access-{name}-{}-{}",
            std::process::id(),
            started.as_nanos()
        )));
        std::fs::create_dir(&directory.0)?;
        Ok(directory)
    }
}

#[cfg(any(unix, feature = "static-files"))]
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn logs_a_unix_socket_peer_as_unix() -> TestResult {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let directory = Directory::new("unix")?;
    let path = directory.0.join("app.sock");
    let server = Server::bind_unix(&path).await?;
    let task = tokio::spawn(server.serve(|_request: Request| async { Response::default() }));

    let mut stream = tokio::net::UnixStream::connect(&path).await?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    stream.read_to_end(&mut Vec::new()).await?;
    let recorded = events.wait_for(1).await?;
    task.abort();

    let clients: Vec<_> = recorded
        .iter()
        .map(|fields| fields["client"].as_str())
        .collect();
    assert_eq!(clients, ["unix"]);
    Ok(())
}

// /task answers with a task that holds the connection's only task place until `release`; anything else reaches `handler`
async fn reset_while_waiting_for_a_task_place(
    handler: impl RequestHandler,
    waiting: &[u8],
) -> Result<Vec<Fields>, Box<dyn Error>> {
    let events = AccessEvents::default();
    let _guard = tracing::subscriber::set_default(events.clone());
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_background_task_limit(1);
    let address = server.local_address()?;
    let release = Arc::new(Notify::new());
    let task = tokio::spawn(server.serve(HoldingTheTaskPlace {
        release: Arc::clone(&release),
        handler: Arc::new(handler),
    }));

    let mut stream = TcpStream::connect(address).await?;
    // sent together, so the second head is in the server's buffer once the first is answered, and is read though the connection is reset
    let requests = [b"GET /task HTTP/1.1\r\nhost: x\r\n\r\n".as_slice(), waiting].concat();
    stream.write_all(&requests).await?;
    tokio::time::timeout(TEST_TIMEOUT, read_until(&mut stream, b"\r\n\r\nok")).await??;
    stream.set_zero_linger()?;
    drop(stream);
    release.notify_one();
    let recorded = events.wait_for(2).await?;
    task.abort();
    Ok(recorded)
}

struct HoldingTheTaskPlace<Handler> {
    release: Arc<Notify>,
    handler: Arc<Handler>,
}

impl<Handler: RequestHandler> RequestHandler for HoldingTheTaskPlace<Handler> {
    fn call(
        self: &Arc<Self>,
        request: Request,
    ) -> impl std::future::Future<Output = Response> + Send + 'static {
        let release = Arc::clone(&self.release);
        let answering = (request.uri().path() != "/task").then(|| self.handler.call(request));
        async move {
            if let Some(answering) = answering {
                return answering.await;
            }
            let tasks = BackgroundTasks::new();
            tasks
                .add(async move { release.notified().await })
                .expect("a list not yet finished takes every task");
            let mut response = Response::new(Body::from("ok"));
            attach_background_tasks(&mut response, tasks);
            response
        }
    }

    fn body_reading(&self, head: &http::request::Parts) -> BodyReading {
        self.handler.body_reading(head)
    }

    fn startup(
        &self,
    ) -> impl std::future::Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send {
        self.handler.startup()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn logs_a_client_that_resets_while_its_request_waits_for_a_task_place_without_a_status()
-> TestResult {
    let recorded = reset_while_waiting_for_a_task_place(
        |_request: Request| ready(Response::default()),
        b"POST /upload HTTP/1.1\r\nhost: x\r\ncontent-length: 10\r\n\r\nabc",
    )
    .await?;

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [
            ["/task", "200", "true"].map(String::from),
            ["/upload", "", "false"].map(String::from),
        ]
    );
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test(flavor = "current_thread")]
async fn logs_a_client_that_resets_during_a_form_read_as_it_arrives_without_a_status() -> TestResult
{
    let mut router = Router::new();
    router.route(
        RouteDescription::new(http::Method::POST, "/note").form_body(Schema::object([
            thermite_core::Field::new("title", Schema::string()),
        ])),
        |_request: Request, _arguments: Arguments| ready(Response::default()),
    )?;

    let recorded = reset_while_waiting_for_a_task_place(
        router,
        b"POST /note HTTP/1.1\r\nhost: x\r\ncontent-type: multipart/form-data; boundary=b\r\ncontent-length: 100\r\n\r\n--b\r\n",
    )
    .await?;

    assert_eq!(
        shown(&recorded, ["path", "status", "complete"]),
        [
            ["/task", "200", "true"].map(String::from),
            ["/note", "", "false"].map(String::from),
        ]
    );
    Ok(())
}
