use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use thermite::http::HeaderValue;
use thermite::http::header::SET_COOKIE;
use thermite::{
    App, CloseCode, StatusCode, TestClient, TestWebSocketError, WebSocket, WebSocketAccept,
    WebSocketDisconnect, WebSocketException, routes, websocket,
};
use tokio::sync::{broadcast, oneshot};
use tokio::time::timeout;

use crate::support::TestResult;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

#[websocket("/welcome")]
async fn welcome(socket: WebSocket) -> Result<(), WebSocketException> {
    let accept = WebSocketAccept::new()
        .with_header(SET_COOKIE, HeaderValue::from_static("seen=1; Path=/"))
        .map_err(|_| WebSocketException::new(CloseCode::INTERNAL_ERROR))?;
    let mut connection = socket.accept_with(accept).await?;
    connection.send_text("welcome").await?;
    Ok(())
}

#[websocket("/guarded")]
async fn guarded(socket: WebSocket) -> Result<(), WebSocketException> {
    let mut connection = socket.accept().await?;
    let password = connection.receive_text().await?;
    if password != "open sesame" {
        return Err(WebSocketException::new(CloseCode::POLICY_VIOLATION).with_reason("wrong"));
    }
    connection.send_text("in").await?;
    Ok(())
}

#[websocket("/closed")]
async fn closed_before_accepting(_socket: WebSocket) -> Result<(), WebSocketException> {
    Err(WebSocketException::new(CloseCode::POLICY_VIOLATION))
}

#[derive(Debug, PartialEq, Deserialize)]
struct Point {
    x: i64,
}

#[tokio::test]
async fn the_headers_a_handler_accepts_with_reach_the_client_and_its_cookies() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![welcome])?).await?;

    let mut socket = client.websocket("/welcome").connect().await?;
    let text = socket.receive_text().await?;

    assert_eq!(text, "welcome");
    assert_eq!(socket.headers()[SET_COOKIE], "seen=1; Path=/");
    assert_eq!(client.cookie("seen").as_deref(), Some("1"));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_exception_after_accepting_closes_with_its_code_and_reason() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![guarded])?).await?;

    let mut wrong = client.websocket("/guarded").connect().await?;
    wrong.send_text("let me in").await?;
    let refused = wrong.receive_text().await.err().ok_or("still open")?;
    let mut right = client.websocket("/guarded").connect().await?;
    right.send_text("open sesame").await?;
    let answer = right.receive_text().await?;

    assert_eq!(
        (refused.code(), refused.reason()),
        (CloseCode::POLICY_VIOLATION, "wrong")
    );
    assert_eq!(answer, "in");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_exception_before_accepting_answers_an_empty_403() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![closed_before_accepting])?).await?;

    let Err(TestWebSocketError::Denied(response)) = client.websocket("/closed").connect().await
    else {
        return Err("the handshake was accepted".into());
    };

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(response.text()?, "");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn iter_text_bytes_and_json_end_when_the_client_leaves() -> TestResult {
    let (report, reported) = oneshot::channel();
    let report = Mutex::new(Some(report));
    let collects = move |socket: WebSocket| {
        let report = report.lock().unwrap_or_else(PoisonError::into_inner).take();
        async move {
            let mut connection = socket.accept().await?;
            let first = connection.iter_text().next().await;
            let bytes = connection.iter_bytes().next().await;
            let points: Vec<Point> = connection.iter_json().collect().await;
            if let Some(report) = report {
                let _ = report.send((first, bytes, points));
            }
            Ok::<_, WebSocketDisconnect>(())
        }
    };
    let client = TestClient::start(App::new().websocket("/collect", collects)?).await?;

    let mut socket = client.websocket("/collect").connect().await?;
    socket.send_text("hello").await?;
    socket.send_bytes(vec![1, 2]).await?;
    socket.send_text(r#"{"x": 1}"#).await?;
    socket.send_text(r#"{"x": 2}"#).await?;
    socket.close(CloseCode::NORMAL, "").await;
    let (first, bytes, points) = timeout(TEST_TIMEOUT, reported).await??;

    assert_eq!(first.as_deref(), Some("hello"));
    assert_eq!(bytes.as_deref(), Some(&[1, 2][..]));
    assert_eq!(points, [Point { x: 1 }, Point { x: 2 }]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_split_connection_forwards_what_others_broadcast_while_it_receives() -> TestResult {
    let (room, _) = broadcast::channel::<String>(8);
    let joins = move |socket: WebSocket| {
        let room = room.clone();
        // subscribed before accepting, so it hears whatever is sent once the client is connected
        let mut heard = room.subscribe();
        async move {
            let (mut sender, mut receiver) = socket.accept().await?.into_split();
            let forwarding = tokio::spawn(async move {
                while let Ok(text) = heard.recv().await {
                    if sender.send_text(text).await.is_err() {
                        break;
                    }
                }
            });
            while let Ok(text) = receiver.receive_text().await {
                let _ = room.send(text);
            }
            forwarding.abort();
            Ok::<_, WebSocketDisconnect>(())
        }
    };
    let client = TestClient::start(App::new().websocket("/room", joins)?).await?;

    let mut alice = client.websocket("/room").connect().await?;
    let mut bob = client.websocket("/room").connect().await?;
    alice.send_text("hi bob").await?;
    let bob_heard = timeout(TEST_TIMEOUT, bob.receive_text()).await??;
    let alice_heard = timeout(TEST_TIMEOUT, alice.receive_text()).await??;

    assert_eq!(bob_heard, "hi bob");
    assert_eq!(alice_heard, "hi bob");
    client.stop().await;
    Ok(())
}
