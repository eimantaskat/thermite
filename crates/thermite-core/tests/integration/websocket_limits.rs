use std::time::Duration;

use bytes::Bytes;
use http::{Method, StatusCode};
use thermite_core::{
    Arguments, CloseCode, InProcessServer, InProcessWebSocket, Message, Request, RouteDescription,
    RouteError, Router, WebSocket, WebSocketHandler, WebSocketHandshake, WebSocketLimits,
    WebSocketSetting,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult, text_response};

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const SHORT: Duration = Duration::from_millis(50);
const YEAR: Duration = Duration::from_hours(365 * 24);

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

fn limited(limits: WebSocketLimits, handler: impl WebSocketHandler) -> Result<Router, RouteError> {
    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws").with_websocket_limits(limits),
        handler,
    )?;
    Ok(router)
}

async fn connect(router: Router) -> Result<InProcessWebSocket, Box<dyn std::error::Error>> {
    let server = InProcessServer::start(router).await?;
    match server.connect(handshake()).await {
        WebSocketHandshake::Accepted(socket) => Ok(socket),
        WebSocketHandshake::Denied(response) => {
            Err(format!("the handshake was denied with {}", response.status()).into())
        }
    }
}

async fn echo(_: Request, _: Arguments, socket: WebSocket) {
    let Ok(mut connection) = socket.accept().await else {
        return;
    };
    while let Ok(message) = connection.receive().await {
        if connection.send(message).await.is_err() {
            break;
        }
    }
}

// a handler that echoes until the connection ends, then reports how it ended
fn reporting_echo(
    report: mpsc::UnboundedSender<CloseCode>,
) -> impl Fn(Request, Arguments, WebSocket) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>>
+ Send
+ Sync
+ 'static {
    move |_, _, socket| {
        let report = report.clone();
        Box::pin(async move {
            let Ok(mut connection) = socket.accept().await else {
                return;
            };
            let ended = loop {
                match connection.receive().await {
                    Ok(message) => {
                        if let Err(ended) = connection.send(message).await {
                            break ended;
                        }
                    }
                    Err(ended) => break ended,
                }
            };
            let _ = report.send(ended.code());
        })
    }
}

fn pings(interval: Duration, timeout: Duration) -> WebSocketLimits {
    WebSocketLimits::default()
        .with_ping_interval(interval)
        .with_ping_timeout(timeout)
        .with_idle_timeout(None)
}

async fn reported(
    codes: &mut mpsc::UnboundedReceiver<CloseCode>,
) -> Result<CloseCode, Box<dyn std::error::Error>> {
    Ok(timeout(TEST_TIMEOUT, codes.recv())
        .await?
        .ok_or("the handler reported nothing")?)
}

#[tokio::test]
async fn a_message_at_the_size_limit_is_received_and_one_byte_more_closes_with_1009() -> TestResult
{
    let limits = WebSocketLimits::default().with_message_size_limit(4);
    let mut socket = connect(limited(limits, echo)?).await?;

    socket.send(Message::Text("abcd".to_owned())).await?;
    let echoed = socket.receive_text().await?;
    socket.send(Message::Text("abcde".to_owned())).await?;
    let closed = socket.receive().await.err().ok_or("still open")?;

    assert_eq!(echoed, "abcd");
    assert_eq!(closed.code(), CloseCode::MESSAGE_TOO_BIG);
    Ok(())
}

#[tokio::test]
async fn the_server_sends_messages_larger_than_its_limit() -> TestResult {
    let limits = WebSocketLimits::default().with_message_size_limit(4);
    let router = limited(
        limits,
        |_: Request, _: Arguments, socket: WebSocket| async move {
            if let Ok(mut connection) = socket.accept().await {
                let _ = connection.send_text("longer than four bytes").await;
            }
        },
    )?;
    let mut socket = connect(router).await?;

    assert_eq!(socket.receive_text().await?, "longer than four bytes");
    Ok(())
}

#[tokio::test]
async fn a_client_that_answers_no_ping_is_dropped_and_the_handler_reads_1006() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    // the client never reads, so it never answers a ping
    let _socket = connect(limited(pings(SHORT, SHORT), reporting_echo(report))?).await?;

    assert_eq!(reported(&mut codes).await?, CloseCode::ABNORMAL);
    Ok(())
}

#[tokio::test]
async fn a_client_that_answers_pings_stays_open_past_the_ping_timeout() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let mut socket = connect(limited(pings(SHORT, SHORT), reporting_echo(report))?).await?;

    // reading answers the pings that arrive meanwhile
    let quiet = timeout(SHORT * 8, socket.receive()).await;
    socket.send(Message::Text("still here".to_owned())).await?;

    assert!(quiet.is_err(), "{quiet:?}");
    assert_eq!(socket.receive_text().await?, "still here");
    assert!(codes.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn pings_go_on_while_the_handler_is_not_receiving() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let router = limited(
        pings(SHORT, SHORT),
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                sleep(SHORT * 6).await;
                if let Err(ended) = connection.send_text("late").await {
                    let _ = report.send(ended.code());
                }
            }
        },
    )?;
    let _socket = connect(router).await?;

    assert_eq!(reported(&mut codes).await?, CloseCode::ABNORMAL);
    Ok(())
}

#[tokio::test]
async fn a_client_that_does_not_take_a_message_within_the_ping_timeout_is_dropped() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let limits = pings(YEAR, SHORT);
    let router = limited(
        limits,
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                // fills the pipe, which the client never reads
                loop {
                    if let Err(ended) = connection.send_bytes(vec![0; 16 * 1024]).await {
                        let _ = report.send(ended.code());
                        return;
                    }
                }
            }
        },
    )?;
    let _socket = connect(router).await?;

    assert_eq!(reported(&mut codes).await?, CloseCode::ABNORMAL);
    Ok(())
}

#[tokio::test]
async fn a_quiet_client_is_closed_with_1001_at_the_idle_timeout() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let limits = WebSocketLimits::default()
        .with_ping_interval(None)
        .with_idle_timeout(SHORT * 4);
    let mut socket = connect(limited(limits, reporting_echo(report))?).await?;

    // each message restarts the idle timeout, so these outlast it together
    for _ in 0..4 {
        sleep(SHORT * 2).await;
        socket.send(Message::Text("ping".to_owned())).await?;
        assert_eq!(socket.receive_text().await?, "ping");
    }
    let closed = timeout(TEST_TIMEOUT, socket.receive())
        .await?
        .err()
        .ok_or("still open")?;

    assert_eq!(closed.code(), CloseCode::GOING_AWAY);
    assert_eq!(reported(&mut codes).await?, CloseCode::GOING_AWAY);
    Ok(())
}

#[tokio::test]
async fn a_message_waiting_for_the_handler_holds_off_the_timeouts() -> TestResult {
    let (report, mut received) = mpsc::unbounded_channel();
    let limits = WebSocketLimits::default()
        .with_ping_interval(SHORT)
        .with_ping_timeout(SHORT)
        .with_idle_timeout(SHORT);
    let router = limited(
        limits,
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                sleep(SHORT * 6).await;
                let _ = report.send(connection.receive().await);
            }
        },
    )?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("first".to_owned())).await?;
    let first = timeout(TEST_TIMEOUT, received.recv())
        .await?
        .ok_or("nothing received")?;

    assert_eq!(first, Ok(Message::Text("first".to_owned())));
    Ok(())
}

#[tokio::test]
async fn a_message_the_handler_leaves_past_the_unread_timeout_closes_with_1011() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let limits = WebSocketLimits::default()
        .with_ping_interval(None)
        .with_idle_timeout(None)
        .with_unread_timeout(SHORT);
    let router = limited(
        limits,
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                // only sends, so a message from the client is never taken
                sleep(SHORT * 6).await;
                if let Err(ended) = connection.send_text("late").await {
                    let _ = report.send(ended.code());
                }
            }
        },
    )?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("unwanted".to_owned())).await?;
    let closed = timeout(TEST_TIMEOUT, socket.receive())
        .await?
        .err()
        .ok_or("still open")?;

    assert_eq!(closed.code(), CloseCode::INTERNAL_ERROR);
    assert_eq!(reported(&mut codes).await?, CloseCode::INTERNAL_ERROR);
    Ok(())
}

#[tokio::test]
async fn without_an_unread_timeout_a_message_waits_for_the_handler() -> TestResult {
    let (report, mut received) = mpsc::unbounded_channel();
    let limits = WebSocketLimits::default()
        .with_ping_interval(None)
        .with_idle_timeout(None)
        .with_unread_timeout(None);
    let router = limited(
        limits,
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                sleep(SHORT * 6).await;
                let _ = report.send(connection.receive().await);
            }
        },
    )?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("first".to_owned())).await?;
    let first = timeout(TEST_TIMEOUT, received.recv())
        .await?
        .ok_or("nothing received")?;

    assert_eq!(first, Ok(Message::Text("first".to_owned())));
    Ok(())
}

#[tokio::test]
async fn a_receive_dropped_by_select_loses_no_message() -> TestResult {
    let router = limited(
        WebSocketLimits::default(),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            let Ok(mut connection) = socket.accept().await else {
                return;
            };
            loop {
                let message = tokio::select! {
                    message = connection.receive() => message,
                    () = sleep(Duration::from_micros(50)) => continue,
                };
                let Ok(message) = message else {
                    return;
                };
                if connection.send(message).await.is_err() {
                    return;
                }
            }
        },
    )?;
    let mut socket = connect(router).await?;

    for number in 0..50 {
        socket.send(Message::Text(number.to_string())).await?;
    }
    let mut echoed = Vec::new();
    for _ in 0..50 {
        echoed.push(socket.receive_text().await?);
    }

    let sent: Vec<String> = (0..50).map(|number: i32| number.to_string()).collect();
    assert_eq!(echoed, sent);
    Ok(())
}

#[tokio::test]
async fn a_router_sets_the_limits_its_routes_leave_unset_before_or_after_them() -> TestResult {
    let mut router = Router::new();
    router.websocket(
        RouteDescription::new(Method::GET, "/ws")
            .with_websocket_limits(WebSocketLimits::default().with_ping_interval(None)),
        echo,
    )?;
    router.set_websocket_limits(WebSocketLimits::default().with_message_size_limit(4))?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("abcd".to_owned())).await?;
    let echoed = socket.receive_text().await?;
    socket.send(Message::Text("abcde".to_owned())).await?;
    let closed = socket.receive().await.err().ok_or("still open")?;

    assert_eq!(echoed, "abcd");
    assert_eq!(closed.code(), CloseCode::MESSAGE_TOO_BIG);
    Ok(())
}

#[tokio::test]
async fn a_route_keeps_its_own_limit_over_the_routers() -> TestResult {
    let mut router = Router::new();
    router.set_websocket_limits(WebSocketLimits::default().with_message_size_limit(4))?;
    router.websocket(
        RouteDescription::new(Method::GET, "/ws")
            .with_websocket_limits(WebSocketLimits::default().with_message_size_limit(8)),
        echo,
    )?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("abcdefgh".to_owned())).await?;

    assert_eq!(socket.receive_text().await?, "abcdefgh");
    Ok(())
}

#[test]
fn an_http_route_with_websocket_limits_is_refused() {
    let mut router = Router::new();

    let added = router.route(
        RouteDescription::new(Method::GET, "/page")
            .with_websocket_limits(WebSocketLimits::default()),
        |_: Request, _: Arguments| async { text_response(StatusCode::OK, "page") },
    );

    assert_eq!(
        added,
        Err(RouteError::WebSocketLimitsOnHttpRoute {
            method: Method::GET,
            path: "/page".to_owned()
        })
    );
}

#[test]
fn a_route_with_a_timeout_out_of_range_is_refused() {
    let mut router = Router::new();
    let at = |timeout: Duration| {
        RouteDescription::new(Method::GET, format!("/{}", timeout.as_nanos()))
            .with_websocket_limits(WebSocketLimits::default().with_idle_timeout(timeout))
    };

    let shortest = router.websocket(at(Duration::from_nanos(1)), echo);
    let longest = router.websocket(at(YEAR), echo);
    let zero = router.websocket(at(Duration::ZERO), echo);
    let past = router.websocket(at(YEAR + Duration::from_nanos(1)), echo);

    assert_eq!(shortest, Ok(()));
    assert_eq!(longest, Ok(()));
    assert_eq!(
        zero,
        Err(RouteError::WebSocketTimeoutOutOfRange {
            path: Some("/0".to_owned()),
            setting: WebSocketSetting::IdleTimeout,
            timeout: Duration::ZERO,
            shortest: Duration::from_nanos(1),
            longest: YEAR,
        })
    );
    assert!(matches!(
        past,
        Err(RouteError::WebSocketTimeoutOutOfRange {
            setting: WebSocketSetting::IdleTimeout,
            ..
        })
    ));
    assert_eq!(
        zero.err().map(|error| error.to_string()),
        Some(
            "the WebSocket idle_timeout of 0ns for `/0` is outside the range it takes, 1ns to 31536000s"
                .to_owned()
        )
    );
}

#[test]
fn a_router_refuses_limits_with_a_timeout_out_of_range_and_keeps_its_own() {
    let mut router = Router::new();
    router
        .set_websocket_limits(WebSocketLimits::default().with_message_size_limit(4))
        .ok();

    let refused =
        router.set_websocket_limits(WebSocketLimits::default().with_ping_timeout(Duration::ZERO));

    assert_eq!(
        refused.clone().err().map(|error| error.to_string()),
        Some(
            "the WebSocket ping_timeout of 0ns is outside the range it takes, 1ns to 31536000s"
                .to_owned()
        )
    );
    assert!(matches!(
        refused,
        Err(RouteError::WebSocketTimeoutOutOfRange { path: None, .. })
    ));
    assert!(format!("{router:?}").contains("message_size: Some(4)"));
    assert_eq!(
        router.set_websocket_limits(WebSocketLimits::default().with_ping_interval(YEAR)),
        Ok(())
    );
}

#[tokio::test]
async fn the_server_pings_a_client_on_the_wire_and_closes_the_connection_when_none_is_answered()
-> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let server =
        RunningServer::start(limited(pings(SHORT, SHORT), reporting_echo(report))?).await?;
    let mut stream = TcpStream::connect(server.address).await?;
    let request = format!(
        "GET /ws HTTP/1.1\r\nhost: x\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: 13\r\nsec-websocket-key: {KEY}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;

    // reads the 101 and the ping after it, answering neither, until the server lets go
    let mut received = Vec::new();
    loop {
        let mut chunk = [0; 1024];
        let read = timeout(TEST_TIMEOUT, stream.read(&mut chunk)).await??;
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
    }

    let head_end = received
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("no 101")?;
    // an empty ping, and no close frame after it, since the client is taken to be gone
    assert_eq!(received.get(head_end + 4..), Some(&[0x89, 0x00][..]));
    assert_eq!(reported(&mut codes).await?, CloseCode::ABNORMAL);
    server.stop().await
}

#[tokio::test]
async fn with_every_timeout_off_a_connection_works_as_before() -> TestResult {
    let limits = WebSocketLimits::default()
        .with_ping_interval(None)
        .with_ping_timeout(None)
        .with_idle_timeout(None);
    let mut socket = connect(limited(limits, echo)?).await?;

    socket.send(Message::Text("hello".to_owned())).await?;

    assert_eq!(socket.receive_text().await?, "hello");
    Ok(())
}

#[tokio::test]
async fn receiving_bytes_closes_with_1003_on_a_text_message() -> TestResult {
    let (report, mut codes) = mpsc::unbounded_channel();
    let router = limited(
        WebSocketLimits::default(),
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            async move {
                let Ok(mut connection) = socket.accept().await else {
                    return;
                };
                if let Err(ended) = connection.receive_bytes().await {
                    let _ = report.send(ended.code());
                }
            }
        },
    )?;
    let mut socket = connect(router).await?;

    socket.send(Message::Text("text".to_owned())).await?;
    let closed = socket.receive().await.err().ok_or("still open")?;

    assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
    assert_eq!(closed.reason(), "expected a binary message");
    assert_eq!(reported(&mut codes).await?, CloseCode::UNSUPPORTED_DATA);
    Ok(())
}

#[tokio::test]
async fn the_test_client_receiving_text_closes_with_1003_on_a_binary_message() -> TestResult {
    let router = limited(
        WebSocketLimits::default(),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            let Ok(mut connection) = socket.accept().await else {
                return;
            };
            if connection.send_bytes(vec![1, 2, 3]).await.is_ok() {
                let _ = connection.receive().await;
            }
        },
    )?;
    let mut socket = connect(router).await?;

    let closed = socket.receive_text().await.err().ok_or("text received")?;

    assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
    assert_eq!(closed.reason(), "expected a text message");
    Ok(())
}

#[tokio::test]
async fn a_handler_that_lets_go_of_its_connection_early_closes_it_when_it_returns() -> TestResult {
    let router = limited(
        WebSocketLimits::default(),
        |_: Request, _: Arguments, socket: WebSocket| async move {
            drop(socket.accept().await);
            sleep(SHORT).await;
        },
    )?;
    let mut socket = connect(router).await?;

    // nothing takes it, so it is dropped
    socket.send(Message::Text("unheard".to_owned())).await?;
    let closed = timeout(TEST_TIMEOUT, socket.receive())
        .await?
        .err()
        .ok_or("still open")?;

    assert_eq!(closed.code(), CloseCode::NORMAL);
    Ok(())
}

// a handler that accepts, waits for the test, then does what `then` says, reporting its outcome
fn waits_then<Outcome: Send + 'static, Done: Future<Output = Outcome> + Send + 'static>(
    then: fn(thermite_core::WebSocketConnection) -> Done,
) -> (
    impl WebSocketHandler,
    tokio::sync::oneshot::Sender<()>,
    mpsc::UnboundedReceiver<Outcome>,
) {
    let (report, outcomes) = mpsc::unbounded_channel();
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    let wait = std::sync::Mutex::new(Some(wait));
    let handler = move |_: Request, _: Arguments, socket: WebSocket| {
        let report = report.clone();
        let wait = wait
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        async move {
            let (Ok(connection), Some(wait)) = (socket.accept().await, wait) else {
                return;
            };
            let _ = wait.await;
            let _ = report.send(then(connection).await);
        }
    };
    (handler, go, outcomes)
}

#[tokio::test]
async fn sending_while_a_message_waits_unread_finds_a_client_that_left() -> TestResult {
    let (handler, go, mut outcomes) = waits_then(|mut connection| async move {
        // the message the client sent waits unread, so the server is not reading
        loop {
            if let Err(ended) = connection.send_text("anyone?").await {
                return ended.code();
            }
        }
    });
    let mut socket = connect(limited(WebSocketLimits::default(), handler)?).await?;

    socket.send(Message::Text("unread".to_owned())).await?;
    drop(socket);
    let _ = go.send(());

    assert_eq!(reported(&mut outcomes).await?, CloseCode::ABNORMAL);
    Ok(())
}

#[tokio::test]
async fn closing_while_a_message_waits_unread_keeps_the_code_though_the_client_left() -> TestResult
{
    let (handler, go, mut outcomes) =
        waits_then(
            |mut connection| async move { connection.close(CloseCode::GOING_AWAY, "bye").await },
        );
    let mut socket = connect(limited(WebSocketLimits::default(), handler)?).await?;

    socket.send(Message::Text("unread".to_owned())).await?;
    drop(socket);
    let _ = go.send(());
    let closed = timeout(TEST_TIMEOUT, outcomes.recv())
        .await?
        .ok_or("nothing reported")?;

    assert_eq!(
        (closed.code(), closed.reason()),
        (CloseCode::GOING_AWAY, "bye")
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_that_outlives_its_server_answers_how_it_closed() -> TestResult {
    let (report, mut outcomes) = mpsc::unbounded_channel();
    let (stopped, wait_until_stopped) = tokio::sync::oneshot::channel::<()>();
    let wait_until_stopped = std::sync::Mutex::new(Some(wait_until_stopped));
    let router = limited(
        WebSocketLimits::default(),
        move |_: Request, _: Arguments, socket: WebSocket| {
            let report = report.clone();
            let wait_until_stopped = wait_until_stopped
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            async move {
                let (Ok(mut connection), Some(wait_until_stopped)) =
                    (socket.accept().await, wait_until_stopped)
                else {
                    return;
                };
                // a task the server doesn't know of keeps the connection past the server's end
                tokio::spawn(async move {
                    let _ = wait_until_stopped.await;
                    let sent = connection.send_text("late").await;
                    let closed = connection.close(CloseCode::NORMAL, "").await;
                    let _ = report.send((sent, closed));
                });
            }
        },
    )?;
    let server =
        RunningServer::start_configured(|server| server.with_shutdown_timeout(SHORT), router)
            .await?;
    let stream = TcpStream::connect(server.address).await?;
    let (mut client, _) =
        tokio_tungstenite::client_async(format!("ws://{}/ws", server.address), stream).await?;

    server.stop().await?;
    let _ = stopped.send(());
    let (sent, closed) = timeout(TEST_TIMEOUT, outcomes.recv())
        .await?
        .ok_or("nothing reported")?;
    let _ = futures_util::StreamExt::next(&mut client).await;

    assert_eq!(
        sent.err().map(|ended| ended.code()),
        Some(CloseCode::SERVICE_RESTART)
    );
    assert_eq!(closed.code(), CloseCode::SERVICE_RESTART);
    Ok(())
}
