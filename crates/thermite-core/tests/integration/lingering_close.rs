use std::error::Error;
use std::future::ready;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use http::StatusCode;
use thermite_core::{Request, Server, ServerError, ServerSetting};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult, text_response};

const BODY_LIMIT: usize = 1024;

async fn start(configure: impl FnOnce(Server) -> Server) -> Result<RunningServer, Box<dyn Error>> {
    let server = RunningServer::start_configured(
        |server| configure(server.with_body_limit(BODY_LIMIT)),
        |_request: Request| ready(text_response(StatusCode::OK, "ok")),
    )
    .await?;
    Ok(server)
}

// keeps writing the body while the answer is read, as a client uploading a large file does
async fn answer_while_writing(
    address: SocketAddr,
    head: &'static [u8],
) -> Result<String, Box<dyn Error>> {
    let stream = TcpStream::connect(address).await?;
    let (mut reading, mut writing) = stream.into_split();
    writing.write_all(head).await?;
    let writer = tokio::spawn(async move {
        let chunk = [b'x'; 1024];
        while writing.write_all(&chunk).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    // busy writing, the client reads only once the server has had time to close
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut answer = Vec::new();
    let read = timeout(TEST_TIMEOUT, reading.read_to_end(&mut answer)).await?;
    // a server closing at once resets the connection, which ends the writing
    let still_writing = !writer.is_finished();
    writer.abort();
    read?;
    assert!(still_writing, "the connection was reset");
    Ok(String::from_utf8(answer)?)
}

#[tokio::test]
async fn a_413_reaches_a_client_still_sending_its_body() -> TestResult {
    let server = start(|server| server.with_linger_timeout(None).with_linger_limit(None)).await?;

    let answer = answer_while_writing(
        server.address,
        b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 10000000\r\n\r\n",
    )
    .await?;

    assert!(answer.starts_with("HTTP/1.1 413 "), "{answer}");
    assert!(
        answer.ends_with(r#"{"detail":"Content Too Large"}"#),
        "{answer}"
    );
    server.stop().await
}

#[tokio::test]
async fn a_408_reaches_a_client_still_sending_its_body() -> TestResult {
    let server = start(|server| {
        server
            .with_body_limit(100_000_000)
            .with_body_read_timeout(Duration::from_millis(100))
            .with_linger_timeout(None)
            .with_linger_limit(None)
    })
    .await?;

    let answer = answer_while_writing(
        server.address,
        b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 10000000\r\n\r\n",
    )
    .await?;

    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
    assert!(
        answer.ends_with(r#"{"detail":"Request Timeout"}"#),
        "{answer}"
    );
    server.stop().await
}

// a connection answered 413 and shut down by the server, which lingers while the client stays
async fn lingering_connection(address: SocketAddr) -> Result<TcpStream, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 10000000\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    timeout(TEST_TIMEOUT, stream.read_to_end(&mut answer)).await??;
    let answer = String::from_utf8(answer)?;
    assert!(answer.starts_with("HTTP/1.1 413 "), "{answer}");
    Ok(stream)
}

// with a connection limit of 1, whether the next connection is answered within `within`
async fn next_answered_within(
    address: SocketAddr,
    within: Duration,
) -> Result<bool, Box<dyn Error>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    let mut answer = Vec::new();
    match timeout(within, stream.read_to_end(&mut answer)).await {
        Ok(read) => {
            read?;
            let answer = String::from_utf8(answer)?;
            assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

const NO_ANSWER_WITHIN: Duration = Duration::from_millis(300);

#[tokio::test]
async fn stops_lingering_once_the_client_closes() -> TestResult {
    let server = start(|server| server.with_connection_limit(1).with_linger_timeout(None)).await?;

    drop(lingering_connection(server.address).await?);

    assert!(next_answered_within(server.address, TEST_TIMEOUT).await?);
    server.stop().await
}

#[tokio::test]
async fn stops_lingering_once_the_linger_timeout_passes() -> TestResult {
    let server = start(|server| {
        server
            .with_connection_limit(1)
            .with_linger_timeout(Duration::from_secs(2))
    })
    .await?;

    let _lingering = lingering_connection(server.address).await?;

    assert!(!next_answered_within(server.address, NO_ANSWER_WITHIN).await?);
    assert!(next_answered_within(server.address, TEST_TIMEOUT).await?);
    server.stop().await
}

#[tokio::test]
async fn stops_lingering_one_byte_past_the_linger_limit() -> TestResult {
    let server = start(|server| {
        server
            .with_connection_limit(1)
            .with_linger_timeout(None)
            .with_linger_limit(1024)
    })
    .await?;
    let mut lingering = lingering_connection(server.address).await?;

    lingering.write_all(&[b'x'; 1024]).await?;
    let at_the_limit = next_answered_within(server.address, NO_ANSWER_WITHIN).await?;
    lingering.write_all(b"x").await?;
    let past_it = next_answered_within(server.address, TEST_TIMEOUT).await?;

    assert!(!at_the_limit);
    assert!(past_it);
    server.stop().await
}

#[tokio::test]
async fn a_graceful_shutdown_waits_for_a_lingering_connection_only_within_its_timeout() -> TestResult
{
    let server = start(|server| {
        server
            .with_linger_timeout(None)
            .with_linger_limit(None)
            .with_shutdown_timeout(Duration::from_millis(200))
    })
    .await?;
    let _lingering = lingering_connection(server.address).await?;
    let started = Instant::now();

    server.stop().await?;

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

#[tokio::test]
async fn refuses_to_serve_with_a_linger_limit_of_0() -> TestResult {
    let error = Server::bind("127.0.0.1:0")
        .await?
        .with_linger_limit(0)
        .serve(|_request: Request| ready(text_response(StatusCode::OK, "")))
        .await
        .err()
        .ok_or("served")?;

    assert!(
        matches!(
            error,
            ServerError::LimitOutOfRange {
                setting: ServerSetting::LingerLimit,
                limit: 0,
                smallest: 1,
                largest: usize::MAX,
            }
        ),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn serves_with_the_largest_linger_limit() -> TestResult {
    let server = start(|server| {
        server
            .with_linger_timeout(None)
            .with_linger_limit(usize::MAX)
    })
    .await?;

    let answer = answer_while_writing(
        server.address,
        b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 10000000\r\n\r\n",
    )
    .await?;

    assert!(answer.starts_with("HTTP/1.1 413 "), "{answer}");
    server.stop().await
}
