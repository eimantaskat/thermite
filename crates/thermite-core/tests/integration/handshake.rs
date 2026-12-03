use http::{Method, StatusCode};
use thermite_core::{Arguments, Request, RouteDescription};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult, one_route, text_response};

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn handshake(version: &str, key: &str) -> String {
    format!(
        "GET /items HTTP/1.1\r\nhost: x\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: {version}\r\nsec-websocket-key: {key}\r\n\r\n"
    )
}

// the head of one response with no body, read off a connection that stays open
async fn head_of_answer(
    stream: &mut TcpStream,
    request: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    stream.write_all(request.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0; 1];
        if timeout(TEST_TIMEOUT, stream.read(&mut byte)).await?? == 0 {
            return Err(format!("the connection closed after {head:?}").into());
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8(head)?.to_ascii_lowercase())
}

// no WebSocket route takes /items in either build, so both answer each handshake the same way
#[tokio::test]
async fn the_server_answers_a_handshake_no_websocket_route_takes_and_keeps_the_connection()
-> TestResult {
    let router = one_route(
        RouteDescription::new(Method::GET, "/items"),
        |_: Request, _: Arguments| async { text_response(StatusCode::OK, "items") },
    )?;
    let server = RunningServer::start(router).await?;
    let mut stream = TcpStream::connect(server.address).await?;

    let valid = head_of_answer(&mut stream, &handshake("13", KEY)).await?;
    let old_version = head_of_answer(&mut stream, &handshake("8", KEY)).await?;
    let short_key = head_of_answer(&mut stream, &handshake("13", "c2hvcnQ=")).await?;
    stream
        .write_all(b"GET /items HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await?;
    let mut plain = String::new();
    timeout(TEST_TIMEOUT, stream.read_to_string(&mut plain)).await??;

    assert!(valid.starts_with("http/1.1 403 forbidden\r\n"), "{valid}");
    assert!(
        old_version.starts_with("http/1.1 426 upgrade required\r\n"),
        "{old_version}"
    );
    assert!(
        old_version.contains("\r\nsec-websocket-version: 13\r\n"),
        "{old_version}"
    );
    assert!(
        short_key.starts_with("http/1.1 400 bad request\r\n"),
        "{short_key}"
    );
    for head in [&valid, &old_version, &short_key] {
        assert!(
            head.contains("\r\ncontent-type: text/plain; charset=utf-8\r\n"),
            "{head}"
        );
        assert!(head.contains("\r\ncontent-length: 0\r\n"), "{head}");
        assert!(!head.contains("\r\nupgrade:"), "{head}");
    }
    assert!(plain.starts_with("HTTP/1.1 200 OK\r\n"), "{plain}");
    assert!(plain.ends_with("\r\n\r\nitems"), "{plain}");
    server.stop().await
}
