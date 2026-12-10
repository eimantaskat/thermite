#![allow(clippy::expect_used)]
use std::convert::Infallible;
use std::error::Error;
use std::future::{pending, ready};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http::StatusCode;
use thermite_core::{
    BackgroundTasks, Body, Request, Response, Server, ServerError, ServerSetting,
    attach_background_tasks,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, Semaphore};
use tokio::time::timeout;

use crate::support::{Events, RunningServer, TEST_TIMEOUT, TestResult, text_response};

// long enough that an answer would have come, short enough to keep the tests quick
const NO_ANSWER_WITHIN: Duration = Duration::from_millis(300);

fn answering_ok() -> impl Fn(Request) -> std::future::Ready<Response> + Send + Sync + 'static {
    |_request: Request| ready(text_response(StatusCode::OK, "ok"))
}

// unlike send_raw, keeps its half open, since hyper drops a half-closed request it has not answered yet
async fn send_whole(address: SocketAddr, request: &[u8]) -> Result<String, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request).await?;
    let mut response = Vec::new();
    timeout(TEST_TIMEOUT, stream.read_to_end(&mut response)).await??;
    Ok(String::from_utf8(response)?)
}

// a keep-alive connection that has had one request answered
async fn answered_connection(address: SocketAddr) -> Result<TcpStream, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    let mut response = [0; 1024];
    let read = timeout(TEST_TIMEOUT, stream.read(&mut response)).await??;
    let response = String::from_utf8_lossy(&response[..read]);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    Ok(stream)
}

async fn waiting_connection(address: SocketAddr) -> Result<TcpStream, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    let mut byte = [0; 1];
    let read = timeout(NO_ANSWER_WITHIN, stream.read(&mut byte)).await;
    assert!(read.is_err(), "answered past the connection limit");
    Ok(stream)
}

async fn read_answer(mut stream: TcpStream) -> Result<String, Box<dyn Error>> {
    let mut response = Vec::new();
    timeout(TEST_TIMEOUT, stream.read_to_end(&mut response)).await??;
    Ok(String::from_utf8(response)?)
}

#[tokio::test]
async fn stops_accepting_at_the_connection_limit_until_a_connection_closes() -> TestResult {
    let server =
        RunningServer::start_configured(|server| server.with_connection_limit(2), answering_ok())
            .await?;

    let first = answered_connection(server.address).await?;
    let _second = answered_connection(server.address).await?;
    let third = waiting_connection(server.address).await?;
    drop(first);
    let answer = read_answer(third).await?;

    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    server.stop().await
}

#[tokio::test]
async fn accepts_any_number_of_connections_when_the_limit_is_off() -> TestResult {
    let server = RunningServer::start_configured(
        |server| server.with_connection_limit(1).with_connection_limit(None),
        answering_ok(),
    )
    .await?;

    let _first = answered_connection(server.address).await?;
    let _second = answered_connection(server.address).await?;

    server.stop().await
}

#[tokio::test]
async fn a_connection_counts_against_the_limit_until_its_background_tasks_have_run() -> TestResult {
    let release = Arc::new(Notify::new());
    let task_release = Arc::clone(&release);
    let server = RunningServer::start_configured(
        |server| server.with_connection_limit(1),
        move |_request: Request| {
            let tasks = BackgroundTasks::new();
            let release = Arc::clone(&task_release);
            tasks
                .add(async move { release.notified().await })
                .expect("a list not yet finished takes every task");
            let mut response = text_response(StatusCode::OK, "ok");
            attach_background_tasks(&mut response, tasks);
            ready(response)
        },
    )
    .await?;

    let first = send_whole(
        server.address,
        b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await?;
    let second = waiting_connection(server.address).await?;
    release.notify_one();
    let answer = read_answer(second).await?;

    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    release.notify_one();
    server.stop().await
}

#[tokio::test]
async fn serves_with_the_largest_connection_limit() -> TestResult {
    let server = RunningServer::start_configured(
        |server| server.with_connection_limit(Semaphore::MAX_PERMITS),
        answering_ok(),
    )
    .await?;

    let _answered = answered_connection(server.address).await?;

    server.stop().await
}

async fn refusal(configure: impl FnOnce(Server) -> Server) -> Result<ServerError, Box<dyn Error>> {
    let events = Events::default();
    let started = events.clone();
    let server = configure(Server::bind("127.0.0.1:0").await?);
    let outcome = timeout(
        TEST_TIMEOUT,
        server.serve(move |_request: Request| {
            started.record("request");
            ready(text_response(StatusCode::OK, "ok"))
        }),
    )
    .await?;
    assert_eq!(events.recorded(), Vec::<&str>::new());
    outcome.err().ok_or_else(|| "served".into())
}

#[tokio::test]
async fn refuses_to_serve_with_a_connection_limit_out_of_range() -> TestResult {
    for limit in [0, Semaphore::MAX_PERMITS + 1] {
        let error = refusal(|server| server.with_connection_limit(limit)).await?;

        assert!(
            matches!(
                error,
                ServerError::LimitOutOfRange {
                    setting: ServerSetting::ConnectionLimit,
                    limit: refused,
                    smallest: 1,
                    largest: Semaphore::MAX_PERMITS,
                } if refused == limit
            ),
            "{error:?}"
        );
    }
    Ok(())
}

// a complete request head of exactly `size` bytes
fn head_of(size: usize) -> Vec<u8> {
    let start = b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\nx-fill: ";
    let end = b"\r\n\r\n";
    let fill = size - start.len() - end.len();
    [start.as_slice(), &vec![b'a'; fill], end].concat()
}

// the first `size` bytes of a head that is longer, so the server has read all it was sent when it refuses
fn unfinished_head_of(size: usize) -> Vec<u8> {
    let mut head = head_of(size + 4);
    head.truncate(size);
    head
}

async fn assert_head_size_limit(server: &RunningServer, limit: usize) -> TestResult {
    let largest = send_whole(server.address, &head_of(limit)).await?;
    let too_large = send_whole(server.address, &unfinished_head_of(limit)).await?;

    assert!(largest.starts_with("HTTP/1.1 200 OK\r\n"), "{largest}");
    assert!(
        too_large.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "{too_large}"
    );
    Ok(())
}

#[tokio::test]
async fn answers_431_to_a_head_over_64_kib_by_default() -> TestResult {
    let server = RunningServer::start(answering_ok()).await?;

    assert_head_size_limit(&server, 64 * 1024).await?;
    server.stop().await
}

#[tokio::test]
async fn answers_431_to_a_head_over_the_head_size_limit() -> TestResult {
    for limit in [8 * 1024, 100_000] {
        let server = RunningServer::start_configured(
            |server| server.with_head_size_limit(limit),
            answering_ok(),
        )
        .await?;

        assert_head_size_limit(&server, limit).await?;
        server.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn refuses_to_serve_with_a_head_size_limit_under_8_kib() -> TestResult {
    let error = refusal(|server| server.with_head_size_limit(8 * 1024 - 1)).await?;

    assert!(
        matches!(
            error,
            ServerError::LimitOutOfRange {
                setting: ServerSetting::HeadSizeLimit,
                limit: 8191,
                smallest: 8192,
                largest: usize::MAX,
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        format!(
            "the head_size_limit of 8191 is outside the range it takes, 8192 to {}",
            usize::MAX
        )
    );
    Ok(())
}

#[tokio::test]
async fn answers_414_to_a_request_target_over_65534_bytes() -> TestResult {
    // a target that long fills the default head size limit first
    let server = RunningServer::start_configured(
        |server| server.with_head_size_limit(128 * 1024),
        answering_ok(),
    )
    .await?;
    let request = |length: usize| {
        let target = format!("/{}", "a".repeat(length - 1));
        format!("GET {target} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
    };

    let longest = send_whole(server.address, request(65_534).as_bytes()).await?;
    let too_long = send_whole(server.address, request(65_535).as_bytes()).await?;

    assert!(longest.starts_with("HTTP/1.1 200 OK\r\n"), "{longest}");
    assert!(
        too_long.starts_with("HTTP/1.1 414 URI Too Long\r\n"),
        "{too_long}"
    );
    server.stop().await
}

// pins hyper's fixed limit, until the server has a setting for it
#[tokio::test]
async fn answers_431_to_a_request_with_over_100_headers() -> TestResult {
    let server = RunningServer::start(answering_ok()).await?;
    let request = |count: usize| {
        let others = (2..count).fold(String::new(), |others, i| others + &format!("x-{i}: v\r\n"));
        format!("GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{others}\r\n")
    };

    let most = send_whole(server.address, request(100).as_bytes()).await?;
    let too_many = send_whole(server.address, request(101).as_bytes()).await?;

    assert!(most.starts_with("HTTP/1.1 200 OK\r\n"), "{most}");
    assert!(
        too_many.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "{too_many}"
    );
    server.stop().await
}

fn recording_requests(events: Events) -> impl Fn(Request) -> std::future::Ready<Response> {
    move |_request: Request| {
        events.record("request");
        ready(text_response(StatusCode::OK, "ok"))
    }
}

// the head of a request with a body of 10 bytes, and its first half
async fn send_half_a_body(address: SocketAddr) -> Result<TcpStream, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(
            b"POST / HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: 10\r\n\r\nhello",
        )
        .await?;
    Ok(stream)
}

async fn send_body_in_halves(
    address: SocketAddr,
    pause: Duration,
) -> Result<String, Box<dyn Error>> {
    let mut stream = send_half_a_body(address).await?;
    tokio::time::sleep(pause).await;
    stream.write_all(b"world").await?;
    read_answer(stream).await
}

#[tokio::test]
async fn answers_408_and_closes_when_the_body_is_slower_than_the_body_read_timeout() -> TestResult {
    let events = Events::default();
    let server = RunningServer::start_configured(
        |server| server.with_body_read_timeout(Duration::from_millis(100)),
        recording_requests(events.clone()),
    )
    .await?;

    let answer = read_answer(send_half_a_body(server.address).await?).await?;

    assert!(
        answer.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "{answer}"
    );
    assert!(answer.contains("\r\nconnection: close\r\n"), "{answer}");
    assert!(
        answer.ends_with(r#"{"detail":"Request Timeout"}"#),
        "{answer}"
    );
    assert_eq!(events.recorded(), Vec::<&str>::new());
    server.stop().await
}

#[tokio::test]
async fn waits_for_a_slow_body_when_the_body_read_timeout_is_off() -> TestResult {
    let events = Events::default();
    let server = RunningServer::start_configured(
        |server| {
            server
                .with_body_read_timeout(Duration::from_millis(50))
                .with_body_read_timeout(None)
        },
        recording_requests(events.clone()),
    )
    .await?;

    let answer = send_body_in_halves(server.address, Duration::from_millis(200)).await?;

    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert_eq!(events.recorded(), ["request"]);
    server.stop().await
}

#[tokio::test]
async fn the_request_timeout_starts_once_the_body_is_read() -> TestResult {
    let events = Events::default();
    let server = RunningServer::start_configured(
        |server| server.with_request_timeout(Duration::from_millis(100)),
        recording_requests(events.clone()),
    )
    .await?;

    let answer = send_body_in_halves(server.address, Duration::from_millis(300)).await?;

    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    server.stop().await
}

struct RecordsDrop(Events);

impl Drop for RecordsDrop {
    fn drop(&mut self) {
        self.0.record("dropped");
    }
}

#[tokio::test]
async fn answers_503_and_drops_the_app_when_it_is_slower_than_the_request_timeout() -> TestResult {
    let events = Events::default();
    let handler_events = events.clone();
    let server = RunningServer::start_configured(
        |server| server.with_request_timeout(Duration::from_millis(100)),
        move |_request: Request| {
            let guard = RecordsDrop(handler_events.clone());
            async move {
                let _guard = guard;
                pending::<Response>().await
            }
        },
    )
    .await?;

    let response = reqwest::get(server.url("/")).await?;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.text().await?,
        r#"{"detail":"Service Unavailable"}"#
    );
    assert_eq!(events.recorded(), ["dropped"]);
    server.stop().await
}

#[tokio::test]
async fn waits_for_a_slow_app_when_the_request_timeout_is_off() -> TestResult {
    let server = RunningServer::start_configured(
        |server| {
            server
                .with_request_timeout(Duration::from_millis(50))
                .with_request_timeout(None)
        },
        |_request: Request| async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            text_response(StatusCode::OK, "slow")
        },
    )
    .await?;

    let response = reqwest::get(server.url("/")).await?;

    assert_eq!(response.text().await?, "slow");
    server.stop().await
}

#[tokio::test]
async fn does_not_cut_a_streamed_body_after_the_request_timeout() -> TestResult {
    let server = RunningServer::start_configured(
        |server| server.with_request_timeout(Duration::from_millis(100)),
        |_request: Request| {
            let chunks = stream::once(async {
                tokio::time::sleep(NO_ANSWER_WITHIN).await;
                Ok::<_, Infallible>(Bytes::from_static(b"late"))
            });
            ready(Response::new(Body::from_stream(chunks)))
        },
    )
    .await?;

    let response = reqwest::get(server.url("/")).await?;

    assert_eq!(response.text().await?, "late");
    server.stop().await
}

struct NotifiesDrop(Arc<Notify>);

impl Drop for NotifiesDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

// hyper drops a body once its last chunk is queued, which can be before the chunk is written
#[tokio::test]
async fn the_keep_alive_timeout_does_not_cut_the_end_of_a_response_read_slowly() -> TestResult {
    const CHUNK: usize = 256 * 1024;
    const CHUNKS: usize = 8;
    let ended = Arc::new(Notify::new());
    let body_ended = Arc::clone(&ended);
    let server = RunningServer::start_configured(
        |server| server.with_keep_alive_timeout(Duration::from_millis(100)),
        move |_request: Request| {
            let guard = NotifiesDrop(Arc::clone(&body_ended));
            let chunks = stream::iter((0..CHUNKS).map(move |_| {
                let _ = &guard;
                Ok::<_, Infallible>(Bytes::from(vec![b'a'; CHUNK]))
            }));
            ready(Response::new(Body::from_stream(chunks)))
        },
    )
    .await?;

    let mut stream = TcpStream::connect(server.address).await?;
    // kept alive, since hyper reads a closing connection no more once its request is in
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    let mut chunk = vec![0; 16 * 1024];
    // slowly enough that the server is always waiting on the socket, until the body is dropped
    let mut ended = std::pin::pin!(ended.notified());
    loop {
        tokio::select! {
            () = &mut ended => break,
            () = tokio::time::sleep(Duration::from_millis(2)) => {
                let read = timeout(TEST_TIMEOUT, stream.read(&mut chunk)).await??;
                answer.extend_from_slice(&chunk[..read]);
            }
        }
    }
    tokio::time::sleep(NO_ANSWER_WITHIN).await;
    timeout(TEST_TIMEOUT, async {
        loop {
            let read = stream.read(&mut chunk).await?;
            answer.extend_from_slice(&chunk[..read]);
            let ends_the_body = answer.ends_with(b"\r\n0\r\n\r\n");
            if read == 0 || ends_the_body {
                return Ok::<_, std::io::Error>(());
            }
        }
    })
    .await??;

    assert!(
        answer.ends_with(b"\r\n0\r\n\r\n"),
        "the response was cut after {} bytes",
        answer.len()
    );
    server.stop().await
}
