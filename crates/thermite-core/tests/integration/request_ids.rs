use std::time::Duration;

use thermite_core::{Request, RequestIds, Response, Server, ServerError, TrustedProxies};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult};

const HEADER: &str = "x-request-id";

fn trusting() -> RequestIds {
    RequestIds::new().trust_incoming()
}

async fn ids_of(proxies: &[&str], sent: &str) -> Result<String, Box<dyn std::error::Error>> {
    let proxies = TrustedProxies::new(proxies)?;
    let server = RunningServer::start_configured(
        |server| {
            server
                .with_trusted_proxies(proxies)
                .with_request_ids(trusting())
        },
        |_request: Request| async { Response::default() },
    )
    .await?;
    let response = reqwest::Client::new()
        .get(server.url("/"))
        .header(HEADER, sent)
        .send()
        .await?;
    server.stop().await?;
    Ok(response.headers()[HEADER].to_str()?.to_owned())
}

#[tokio::test]
async fn keeps_an_incoming_id_only_from_a_trusted_proxy() -> TestResult {
    let from_a_proxy = ids_of(&["127.0.0.1"], "from-proxy").await?;
    let from_anyone_else = ids_of(&["10.0.0.1"], "from-client").await?;

    assert_eq!(from_a_proxy, "from-proxy");
    assert_ne!(from_anyone_else, "from-client");
    assert_eq!(from_anyone_else.len(), 36);
    Ok(())
}

#[tokio::test]
async fn refuses_to_serve_trusting_incoming_ids_without_a_trusted_proxy() -> TestResult {
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_request_ids(trusting());

    let outcome = timeout(
        TEST_TIMEOUT,
        server.serve(|_request: Request| async { Response::default() }),
    )
    .await?;

    assert!(
        matches!(outcome, Err(ServerError::IncomingRequestIdsUntrusted)),
        "{outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_read_timeout_carries_the_id() -> TestResult {
    let server = RunningServer::start_configured(
        |server| {
            server
                .with_body_read_timeout(Duration::from_millis(50))
                .with_trusted_proxies(TrustedProxies::any())
                .with_request_ids(trusting())
        },
        |_request: Request| async { Response::default() },
    )
    .await?;

    let mut stream = TcpStream::connect(server.address).await?;
    stream
        .write_all(
            b"POST / HTTP/1.1\r\nhost: x\r\nx-request-id: slow\r\ncontent-length: 10\r\n\r\nabc",
        )
        .await?;
    let mut answer = Vec::new();
    timeout(TEST_TIMEOUT, stream.read_to_end(&mut answer)).await??;
    server.stop().await?;

    let answer = String::from_utf8(answer)?;
    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
    assert!(answer.contains("\r\nx-request-id: slow\r\n"), "{answer}");
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handshake_answer_carries_the_id() -> TestResult {
    use http::Method;
    use thermite_core::{Arguments, CloseCode, RouteDescription, Router, WebSocket};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws"),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            if let Ok(mut connection) = socket.accept().await {
                let _ = connection.close(CloseCode::NORMAL, "done").await;
            }
        },
    )?;
    let server = RunningServer::start_configured(
        |server| {
            server
                .with_trusted_proxies(TrustedProxies::any())
                .with_request_ids(trusting())
        },
        router,
    )
    .await?;

    let mut request = format!("ws://{}/ws", server.address).into_client_request()?;
    request
        .headers_mut()
        .insert(HEADER, http::HeaderValue::from_static("socket"));
    let stream = TcpStream::connect(server.address).await?;
    let (socket, response) = tokio_tungstenite::client_async(request, stream).await?;
    drop(socket);
    server.stop().await?;

    assert_eq!(response.status(), http::StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(response.headers()[HEADER], "socket");
    Ok(())
}
