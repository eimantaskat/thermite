use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use http::Method;
use serde::Deserialize;
use thermite_core::{
    Arguments, CloseCode, InProcessServer, InProcessWebSocket, Message, Request, RouteDescription,
    RouteError, Router, WebSocket, WebSocketDisconnect, WebSocketException, WebSocketHandler,
    WebSocketHandshake, WebSocketLimits,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout};

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult};
use crate::websocket_accept::Raising;

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const SHORT: Duration = Duration::from_millis(50);

fn handshake() -> Request {
    http::Request::builder()
        .uri("/ws")
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", KEY)
        .body(Bytes::new())
        .unwrap_or_default()
}

fn router(limits: WebSocketLimits, handler: impl WebSocketHandler) -> Result<Router, RouteError> {
    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws").with_websocket_limits(limits),
        handler,
    )?;
    Ok(router)
}

async fn connect(
    limits: WebSocketLimits,
    handler: impl WebSocketHandler,
) -> Result<InProcessWebSocket, Box<dyn std::error::Error>> {
    let server = InProcessServer::start(router(limits, handler)?).await?;
    match server.connect(handshake()).await {
        WebSocketHandshake::Accepted(socket) => Ok(socket),
        WebSocketHandshake::Denied(response) => {
            Err(format!("the handshake was denied with {}", response.status()).into())
        }
    }
}

async fn closed_with(
    socket: &mut InProcessWebSocket,
) -> Result<WebSocketDisconnect, Box<dyn std::error::Error>> {
    loop {
        match timeout(TEST_TIMEOUT, socket.receive()).await? {
            Ok(_) => {}
            Err(closed) => return Ok(closed),
        }
    }
}

// a handler that reports once what `then` gives, with a channel per test
fn reporting<Report, Ending>(
    then: fn(WebSocket, mpsc::UnboundedSender<Report>) -> Ending,
) -> (impl WebSocketHandler, mpsc::UnboundedReceiver<Report>)
where
    Report: Send + 'static,
    Ending: Future<Output = ()> + Send + 'static,
{
    let (report, reports) = mpsc::unbounded_channel();
    let handler = move |_: Request, _: Arguments, socket: WebSocket| then(socket, report.clone());
    (handler, reports)
}

async fn split_echo(_: Request, _: Arguments, socket: WebSocket) {
    let Ok(connection) = socket.accept().await else {
        return;
    };
    let (mut sender, mut receiver) = connection.into_split();
    let (forward, mut forwarded) = mpsc::channel(1);
    let receiving = tokio::spawn(async move {
        while let Ok(message) = receiver.receive().await {
            if forward.send(message).await.is_err() {
                break;
            }
        }
    });
    let sending = tokio::spawn(async move {
        while let Some(message) = forwarded.recv().await {
            if sender.send(message).await.is_err() {
                break;
            }
        }
    });
    let _ = tokio::join!(receiving, sending);
}

#[tokio::test]
async fn the_halves_of_a_split_connection_work_from_tasks_of_their_own() -> TestResult {
    let mut socket = connect(WebSocketLimits::default(), split_echo).await?;

    socket.send(Message::Text("one".to_owned())).await?;
    socket
        .send(Message::Binary(Bytes::from_static(b"two")))
        .await?;
    let first = timeout(TEST_TIMEOUT, socket.receive()).await??;
    let second = timeout(TEST_TIMEOUT, socket.receive()).await??;
    let closed = socket.close(CloseCode::GOING_AWAY, "").await;

    assert_eq!(first, Message::Text("one".to_owned()));
    assert_eq!(second, Message::Binary(Bytes::from_static(b"two")));
    assert_eq!(closed.code(), CloseCode::GOING_AWAY);
    Ok(())
}

#[tokio::test]
async fn a_half_that_outlives_the_handler_keeps_the_connection_open_until_dropped() -> TestResult {
    let handler = |_: Request, _: Arguments, socket: WebSocket| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (mut sender, _receiver) = connection.into_split();
        tokio::spawn(async move {
            sleep(SHORT).await;
            let _ = sender.send_text("later").await;
        });
    };
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    let later = timeout(TEST_TIMEOUT, socket.receive_text()).await??;
    let closed = closed_with(&mut socket).await?;

    assert_eq!(later, "later");
    assert_eq!(closed.code(), CloseCode::NORMAL);
    Ok(())
}

#[tokio::test]
async fn closed_answers_once_the_client_leaves() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (sender, _receiver) = connection.into_split();
        let _ = report.send(sender.closed().await);
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket
        .close(CloseCode::new(4001).ok_or("code")?, "gone")
        .await;
    let closed = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!((closed.code().as_u16(), closed.reason()), (4001, "gone"));
    Ok(())
}

#[tokio::test]
async fn closed_answers_once_the_other_half_closes() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (sender, mut receiver) = connection.into_split();
        let waiting = tokio::spawn(async move { sender.closed().await });
        // a binary message is of the wrong kind, so the receiver closes with 1003
        let _ = receiver.receive_text().await;
        if let Ok(closed) = waiting.await {
            let _ = report.send(closed);
        }
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket
        .send(Message::Binary(Bytes::from_static(b"x")))
        .await?;
    let client_saw = closed_with(&mut socket).await?;
    let closed = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
    assert_eq!(client_saw.code(), CloseCode::UNSUPPORTED_DATA);
    Ok(())
}

// the sender waits for the close, leaving the receiver dropped
async fn drops_its_receiver(_: Request, _: Arguments, socket: WebSocket) {
    let Ok(connection) = socket.accept().await else {
        return;
    };
    let (sender, receiver) = connection.into_split();
    drop(receiver);
    sender.closed().await;
}

#[tokio::test]
async fn a_message_after_the_receiver_is_dropped_closes_with_1011() -> TestResult {
    let (handler, mut dropped) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (sender, receiver) = connection.into_split();
        drop(receiver);
        let _ = report.send(());
        sender.closed().await;
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;
    timeout(TEST_TIMEOUT, dropped.recv()).await?;

    socket.send(Message::Text("unheard".to_owned())).await?;

    assert_eq!(
        closed_with(&mut socket).await?.code(),
        CloseCode::INTERNAL_ERROR
    );
    Ok(())
}

#[tokio::test]
async fn a_client_is_still_timed_after_the_receiver_is_dropped() -> TestResult {
    let limits = WebSocketLimits::default().with_idle_timeout(SHORT);
    let mut socket = connect(limits, drops_its_receiver).await?;

    assert_eq!(
        closed_with(&mut socket).await?.code(),
        CloseCode::GOING_AWAY
    );
    Ok(())
}

#[tokio::test]
async fn a_message_left_unread_when_the_receiver_is_dropped_closes_with_1011() -> TestResult {
    let (go, wait) = oneshot::channel::<()>();
    let wait = Mutex::new(Some(wait));
    let handler = move |_: Request, _: Arguments, socket: WebSocket| {
        let wait = wait.lock().unwrap_or_else(PoisonError::into_inner).take();
        async move {
            let (Ok(connection), Some(wait)) = (socket.accept().await, wait) else {
                return;
            };
            let _ = wait.await;
            let (sender, receiver) = connection.into_split();
            drop(receiver);
            sender.closed().await;
        }
    };
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    // read ahead of the handler or not when the receiver is dropped, nothing takes it
    socket.send(Message::Text("unread".to_owned())).await?;
    let _ = go.send(());

    assert_eq!(
        closed_with(&mut socket).await?.code(),
        CloseCode::INTERNAL_ERROR
    );
    Ok(())
}

// the sender is kept by a task that waits for the close and reports it
fn keeps_the_sender(
    connection: thermite_core::WebSocketConnection,
    report: mpsc::UnboundedSender<WebSocketDisconnect>,
) {
    let (sender, _receiver) = connection.into_split();
    tokio::spawn(async move {
        let _ = report.send(sender.closed().await);
    });
}

async fn raises_while_a_half_is_held(
    _: Request,
    _: Arguments,
    socket: WebSocket,
    report: mpsc::UnboundedSender<WebSocketDisconnect>,
) -> Result<(), WebSocketException> {
    keeps_the_sender(socket.accept().await?, report);
    Err(WebSocketException::new(CloseCode::POLICY_VIOLATION).with_reason("no entry"))
}

#[tokio::test]
async fn an_exception_closes_at_once_though_a_half_is_still_held() -> TestResult {
    let (report, mut reports) = mpsc::unbounded_channel();
    let handler = Raising(move |request, arguments, socket| {
        raises_while_a_half_is_held(request, arguments, socket, report.clone())
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    let client_saw = closed_with(&mut socket).await?;
    let half_saw = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(
        (client_saw.code(), client_saw.reason()),
        (CloseCode::POLICY_VIOLATION, "no entry")
    );
    assert_eq!(half_saw.code(), CloseCode::POLICY_VIOLATION);
    Ok(())
}

// a handler that panics is what this test is about
#[allow(clippy::panic)]
async fn panics_while_a_half_is_held(
    _: Request,
    _: Arguments,
    socket: WebSocket,
    report: mpsc::UnboundedSender<WebSocketDisconnect>,
) {
    if let Ok(connection) = socket.accept().await {
        keeps_the_sender(connection, report);
        panic!("after splitting");
    }
}

#[tokio::test]
async fn a_panic_closes_with_1011_at_once_though_a_half_is_still_held() -> TestResult {
    let (report, mut reports) = mpsc::unbounded_channel();
    let handler = move |request, arguments, socket| {
        panics_while_a_half_is_held(request, arguments, socket, report.clone())
    };
    let server = InProcessServer::start(router(WebSocketLimits::default(), handler)?)
        .await?
        .catch_panics();
    let WebSocketHandshake::Accepted(mut socket) = server.connect(handshake()).await else {
        return Err("the handshake was denied".into());
    };

    let client_saw = closed_with(&mut socket).await?;
    let half_saw = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(client_saw.code(), CloseCode::INTERNAL_ERROR);
    assert_eq!(half_saw.code(), CloseCode::INTERNAL_ERROR);
    Ok(())
}

#[tokio::test]
async fn a_half_kept_past_the_close_holds_neither_the_connection_nor_the_shutdown() -> TestResult {
    let handler = |_: Request, _: Arguments, socket: WebSocket| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (sender, _receiver) = connection.into_split();
        tokio::spawn(async move {
            let _kept = sender;
            std::future::pending::<()>().await;
        });
    };
    let server = RunningServer::start(router(WebSocketLimits::default(), handler)?).await?;
    let stream = TcpStream::connect(server.address).await?;
    let (mut client, _) =
        tokio_tungstenite::client_async(format!("ws://{}/ws", server.address), stream).await?;

    client.close(None).await?;
    while let Some(received) = timeout(TEST_TIMEOUT, client.next()).await? {
        received?;
    }

    // the server would wait out its 30 s shutdown timeout on a connection still held
    server.stop().await
}

#[tokio::test]
async fn iter_text_gives_each_text_message_and_ends_when_the_client_closes() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(mut connection) = socket.accept().await else {
            return;
        };
        let mut texts = connection.iter_text();
        let mut seen = Vec::new();
        while let Some(text) = texts.next().await {
            seen.push(text);
        }
        // a stream that ended stays ended
        let again = texts.next().await;
        let _ = report.send((seen, again));
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket.send(Message::Text("a".to_owned())).await?;
    socket.send(Message::Text("b".to_owned())).await?;
    socket.close(CloseCode::NORMAL, "").await;
    let (seen, again) = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(seen, ["a", "b"]);
    assert_eq!(again, None);
    Ok(())
}

#[tokio::test]
async fn iter_text_closes_with_1003_on_a_binary_message_and_ends() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(mut connection) = socket.accept().await else {
            return;
        };
        let seen: Vec<String> = connection.iter_text().collect().await;
        let _ = report.send(seen);
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket.send(Message::Text("a".to_owned())).await?;
    socket
        .send(Message::Binary(Bytes::from_static(b"b")))
        .await?;
    let closed = closed_with(&mut socket).await?;
    let seen = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(seen, ["a"]);
    assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
    Ok(())
}

#[tokio::test]
async fn iter_bytes_gives_binary_messages_and_closes_with_1003_on_text() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(mut connection) = socket.accept().await else {
            return;
        };
        let seen: Vec<Bytes> = connection.iter_bytes().collect().await;
        let _ = report.send(seen);
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket
        .send(Message::Binary(Bytes::from_static(b"\x01")))
        .await?;
    socket.send(Message::Text("no".to_owned())).await?;
    let closed = closed_with(&mut socket).await?;
    let seen = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(seen, [Bytes::from_static(b"\x01")]);
    assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
    Ok(())
}

#[derive(Debug, PartialEq, Deserialize)]
struct Move {
    x: i32,
}

#[tokio::test]
async fn iter_json_reads_each_message_and_closes_with_1007_on_one_that_is_not_json_of_the_type()
-> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (_sender, mut receiver) = connection.into_split();
        let seen: Vec<Move> = receiver.iter_json().collect().await;
        let _ = report.send(seen);
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket.send(Message::Text(r#"{"x": 1}"#.to_owned())).await?;
    socket
        .send(Message::Text(r#"{"x": "one"}"#.to_owned()))
        .await?;
    let closed = closed_with(&mut socket).await?;
    let seen = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(seen, [Move { x: 1 }]);
    assert_eq!(closed.code(), CloseCode::INVALID_DATA);
    assert!(
        closed.reason().contains("invalid type"),
        "{}",
        closed.reason()
    );
    Ok(())
}

#[tokio::test]
async fn receive_json_closes_with_1007_on_an_object_that_repeats_a_key() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (_sender, mut receiver) = connection.into_split();
        let first = receiver
            .receive_json::<std::collections::HashMap<String, i32>>()
            .await
            .ok();
        let second = receiver.receive_json::<serde_json::Value>().await.ok();
        let _ = report.send([first.map(|map| map.len()), second.map(|_| 0)]);
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    socket
        .send(Message::Text(r#"{"x": 1, "y": 2}"#.to_owned()))
        .await?;
    socket
        .send(Message::Text(r#"{"a": {"x": 1, "x": 2}}"#.to_owned()))
        .await?;
    let closed = closed_with(&mut socket).await?;
    let seen = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(seen, [Some(2), None]);
    assert_eq!(closed.code(), CloseCode::INVALID_DATA);
    assert!(
        closed.reason().starts_with("duplicate key `x`"),
        "{}",
        closed.reason()
    );
    Ok(())
}

#[tokio::test]
async fn a_sender_sends_json_and_closes_with_1011_on_a_value_that_does_not_serialize() -> TestResult
{
    let (go, wait) = oneshot::channel::<()>();
    let wait = Mutex::new(Some(wait));
    let handler = move |_: Request, _: Arguments, socket: WebSocket| {
        let wait = wait.lock().unwrap_or_else(PoisonError::into_inner).take();
        async move {
            let (Ok(connection), Some(wait)) = (socket.accept().await, wait) else {
                return;
            };
            let (mut sender, _receiver) = connection.into_split();
            let _ = sender.send_json(&[1, 2]).await;
            let _ = wait.await;
            let unwritable = std::collections::HashMap::from([((1, 2), 3)]);
            let _ = sender.send_json(&unwritable).await;
        }
    };
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    let first = timeout(TEST_TIMEOUT, socket.receive_text()).await??;
    let _ = go.send(());

    assert_eq!(first, "[1,2]");
    assert_eq!(
        closed_with(&mut socket).await?.code(),
        CloseCode::INTERNAL_ERROR
    );
    Ok(())
}

#[tokio::test]
async fn the_halves_answer_the_close_once_the_connection_has_closed() -> TestResult {
    let (handler, mut reports) = reporting(|socket, report| async move {
        let Ok(connection) = socket.accept().await else {
            return;
        };
        let (mut sender, mut receiver) = connection.into_split();
        let shown = format!("{sender:?} {receiver:?}");
        let closed = sender.close(CloseCode::GOING_AWAY, "done").await;
        let sent = sender.send_bytes(Bytes::from_static(b"late")).await;
        let read = receiver.receive_bytes().await;
        let again = sender.close(CloseCode::NORMAL, "").await;
        let _ = report.send((closed, sent, read.err(), again, shown));
    });
    let mut socket = connect(WebSocketLimits::default(), handler).await?;

    let client_saw = closed_with(&mut socket).await?;
    let (closed, sent, received, again, shown) = timeout(TEST_TIMEOUT, reports.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(
        (closed.code(), closed.reason()),
        (CloseCode::GOING_AWAY, "done")
    );
    assert_eq!(sent, Err(closed.clone()));
    assert_eq!(received, Some(closed.clone()));
    assert_eq!(again, closed);
    assert_eq!(shown, "WebSocketSender { .. } WebSocketReceiver { .. }");
    assert_eq!(client_saw.code(), CloseCode::GOING_AWAY);
    Ok(())
}
