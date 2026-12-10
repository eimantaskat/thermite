use std::convert::Infallible;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use thermite_core::{Body, Request, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult};

const WRITE_TIMEOUT: Duration = Duration::from_millis(300);
const CHUNK: usize = 64 * 1024;
// more than the buffers between the server and the client hold, so a client that stops reading stops the server's writes
const FINITE_BODY: usize = 8 * 1024 * 1024;

// /endless streams without end, anything else streams FINITE_BODY bytes
fn streaming() -> impl Fn(Request) -> std::future::Ready<Response> + Send + Sync + 'static {
    |request: Request| std::future::ready(streamed(request.uri().path()))
}

fn streamed(path: &str) -> Response {
    let chunk = Bytes::from(vec![b'x'; CHUNK]);
    let body = if path == "/endless" {
        Body::from_stream(stream::repeat(Ok::<_, Infallible>(chunk)))
    } else {
        Body::from_stream(stream::iter(
            std::iter::repeat_n(chunk, FINITE_BODY / CHUNK).map(Ok::<_, Infallible>),
        ))
    };
    Response::new(body)
}

async fn asking(
    server: &RunningServer,
    path: &str,
) -> Result<TcpStream, Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(server.address).await?;
    let request = format!("GET {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    Ok(stream)
}

// what the client reads until the connection ends, a reset counting as its end
async fn read_until_closed(stream: &mut TcpStream, pause: Duration) -> Vec<u8> {
    let mut read = Vec::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return read,
            Ok(count) => read.extend_from_slice(&buffer[..count]),
        }
        tokio::time::sleep(pause).await;
    }
}

#[tokio::test]
async fn closes_the_connection_of_a_client_that_stops_reading_past_the_write_timeout() -> TestResult
{
    let server = RunningServer::start_configured(
        |server| server.with_write_timeout(WRITE_TIMEOUT),
        streaming(),
    )
    .await?;
    let mut stream = asking(&server, "/endless").await?;

    tokio::time::sleep(WRITE_TIMEOUT * 3).await;
    let read = timeout(TEST_TIMEOUT, read_until_closed(&mut stream, Duration::ZERO)).await?;

    assert!(read.starts_with(b"HTTP/1.1 200"));
    assert!(!read.ends_with(b"\r\n0\r\n\r\n"), "the endless body ended");
    server.stop().await
}

#[tokio::test]
async fn sends_the_whole_body_to_a_client_reading_slowly_within_the_write_timeout() -> TestResult {
    let server = RunningServer::start_configured(
        |server| server.with_write_timeout(WRITE_TIMEOUT),
        streaming(),
    )
    .await?;
    let mut stream = asking(&server, "/finite").await?;

    let read = timeout(
        TEST_TIMEOUT * 4,
        read_until_closed(&mut stream, Duration::from_millis(5)),
    )
    .await?;

    assert!(read.starts_with(b"HTTP/1.1 200"));
    assert!(read.len() > FINITE_BODY, "read {} bytes", read.len());
    assert!(read.ends_with(b"\r\n0\r\n\r\n"), "the body was cut short");
    server.stop().await
}

#[tokio::test]
async fn waits_for_a_client_that_stops_reading_when_the_write_timeout_is_off() -> TestResult {
    let server =
        RunningServer::start_configured(|server| server.with_write_timeout(None), streaming())
            .await?;
    let mut stream = asking(&server, "/endless").await?;

    tokio::time::sleep(WRITE_TIMEOUT * 3).await;
    let reading = timeout(
        WRITE_TIMEOUT * 3,
        read_until_closed(&mut stream, Duration::ZERO),
    )
    .await;

    assert!(reading.is_err(), "the connection was closed");
    drop(stream);
    server.stop().await
}
