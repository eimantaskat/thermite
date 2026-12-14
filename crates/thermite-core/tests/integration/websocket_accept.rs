use std::sync::{Mutex, PoisonError};

use bytes::Bytes;
use futures_util::StreamExt;
use http::header::{CONTENT_TYPE, SEC_WEBSOCKET_PROTOCOL, SET_COOKIE};
use http::{HeaderName, HeaderValue, Method, StatusCode};
use thermite_core::{
    Arguments, CloseCode, InProcessServer, InProcessWebSocket, Message, Request, RouteDescription,
    RouteError, Router, WebSocket, WebSocketAccept, WebSocketException, WebSocketHandler,
    WebSocketHandshake,
};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult};

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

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

// a handler that may end with an exception, which a closure giving `()` cannot
pub struct Raising<Function>(pub Function);

impl<Function, Output> WebSocketHandler for Raising<Function>
where
    Function: Fn(Request, Arguments, WebSocket) -> Output + Send + Sync + 'static,
    Output: Future<Output = Result<(), WebSocketException>> + Send,
{
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: WebSocket,
    ) -> impl Future<Output = Result<(), WebSocketException>> + Send {
        (self.0)(request, arguments, socket)
    }
}

fn router(handler: impl WebSocketHandler) -> Result<Router, RouteError> {
    let mut router = Router::new();
    router.websocket(RouteDescription::new(Method::GET, "/ws"), handler)?;
    Ok(router)
}

async fn answer(router: Router) -> Result<WebSocketHandshake, Box<dyn std::error::Error>> {
    let server = InProcessServer::start(router).await?.catch_panics();
    Ok(server.connect(handshake()).await)
}

async fn connect(router: Router) -> Result<InProcessWebSocket, Box<dyn std::error::Error>> {
    match answer(router).await? {
        WebSocketHandshake::Accepted(socket) => Ok(socket),
        WebSocketHandshake::Denied(response) => {
            Err(format!("the handshake was denied with {}", response.status()).into())
        }
    }
}

fn with_cookies() -> Result<WebSocketAccept, Box<dyn std::error::Error>> {
    Ok(WebSocketAccept::new()
        .with_subprotocol(HeaderValue::from_static("chat"))?
        .with_header(SET_COOKIE, HeaderValue::from_static("a=1"))?
        .with_header(SET_COOKIE, HeaderValue::from_static("b=2"))?
        .with_header(
            HeaderName::from_static("x-room"),
            HeaderValue::from_static("lobby"),
        )?)
}

async fn accepts_with_cookies(_: Request, _: Arguments, socket: WebSocket) {
    let Ok(accept) = with_cookies() else {
        return;
    };
    if let Ok(mut connection) = socket.accept_with(accept).await {
        let _ = connection.receive().await;
    }
}

fn policy_violation() -> WebSocketException {
    WebSocketException::new(CloseCode::POLICY_VIOLATION).with_reason("no entry")
}

fn offering_chat() -> Request {
    let mut request = handshake();
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static("json, chat"),
    );
    request
}

#[tokio::test]
async fn the_101_carries_the_headers_and_subprotocol_the_handler_accepts_with() -> TestResult {
    let server = InProcessServer::start(router(accepts_with_cookies)?).await?;
    let WebSocketHandshake::Accepted(socket) = server.connect(offering_chat()).await else {
        return Err("the handshake was denied".into());
    };

    let headers = socket.headers();
    let cookies: Vec<_> = headers.get_all(SET_COOKIE).iter().collect();
    assert_eq!(cookies, ["a=1", "b=2"]);
    assert_eq!(headers["x-room"], "lobby");
    assert_eq!(headers[SEC_WEBSOCKET_PROTOCOL], "chat");
    Ok(())
}

#[tokio::test]
async fn the_headers_the_handler_accepts_with_reach_a_client_over_the_wire() -> TestResult {
    let server = RunningServer::start(router(accepts_with_cookies)?).await?;
    let stream = TcpStream::connect(server.address).await?;
    let mut request = format!("ws://{}/ws", server.address).into_client_request()?;
    request
        .headers_mut()
        .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("chat"));

    let (socket, response) = tokio_tungstenite::client_async(request, stream).await?;
    drop(socket);

    let cookies: Vec<_> = response.headers().get_all(SET_COOKIE).iter().collect();
    assert_eq!(cookies, ["a=1", "b=2"]);
    assert_eq!(response.headers()["x-room"], "lobby");
    server.stop().await
}

async fn refuses_who_asks(
    _: Request,
    _: Arguments,
    socket: WebSocket,
) -> Result<(), WebSocketException> {
    let mut connection = socket.accept().await?;
    let text = connection.receive_text().await?;
    if text == "let me in" {
        return Err(policy_violation());
    }
    Ok(())
}

async fn refuses_once_accepted(
    _: Request,
    _: Arguments,
    socket: WebSocket,
) -> Result<(), WebSocketException> {
    let _connection = socket.accept().await?;
    Err(policy_violation())
}

#[tokio::test]
async fn an_exception_after_accepting_closes_with_its_code_and_reason() -> TestResult {
    let mut socket = connect(router(Raising(refuses_who_asks))?).await?;

    socket.send(Message::Text("let me in".to_owned())).await?;
    let closed = timeout(TEST_TIMEOUT, socket.receive())
        .await?
        .err()
        .ok_or("still open")?;

    assert_eq!(
        (closed.code(), closed.reason()),
        (CloseCode::POLICY_VIOLATION, "no entry")
    );
    Ok(())
}

#[tokio::test]
async fn an_exception_after_accepting_closes_with_its_code_over_the_wire() -> TestResult {
    let server = RunningServer::start(router(Raising(refuses_once_accepted))?).await?;
    let stream = TcpStream::connect(server.address).await?;
    let (mut socket, _) =
        tokio_tungstenite::client_async(format!("ws://{}/ws", server.address), stream).await?;

    let mut frame = None;
    while let Some(received) = timeout(TEST_TIMEOUT, socket.next()).await? {
        if let tungstenite::Message::Close(close) = received? {
            frame = close;
        }
    }

    let frame = frame.ok_or("no close frame")?;
    assert_eq!(u16::from(frame.code), 1008);
    assert_eq!(frame.reason.as_str(), "no entry");
    server.stop().await
}

#[tokio::test]
async fn an_exception_before_accepting_answers_the_handshake_an_empty_403() -> TestResult {
    let returns =
        |_: Request, _: Arguments, _: WebSocket| async { Err::<(), _>(policy_violation()) };
    let drops_the_socket_first = |_: Request, _: Arguments, socket: WebSocket| async move {
        drop(socket);
        tokio::task::yield_now().await;
        Err::<(), _>(policy_violation())
    };

    for router in [
        router(Raising(returns))?,
        router(Raising(drops_the_socket_first))?,
    ] {
        let WebSocketHandshake::Denied(response) = answer(router).await? else {
            return Err("the handshake was accepted".into());
        };

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.body().as_bytes(), Some(&Bytes::new()));
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_exception_after_denying_leaves_the_denial() -> TestResult {
    let handler = |_: Request, _: Arguments, socket: WebSocket| async move {
        let mut response = thermite_core::Response::default();
        *response.status_mut() = StatusCode::UNAUTHORIZED;
        socket.deny(response);
        Err::<(), _>(policy_violation())
    };

    let WebSocketHandshake::Denied(response) = answer(router(Raising(handler))?).await? else {
        return Err("the handshake was accepted".into());
    };

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn a_disconnect_passed_on_with_a_question_mark_ends_the_handler_with_the_clients_code()
-> TestResult {
    let (report, reported) = oneshot::channel();
    let report = Mutex::new(Some(report));
    let handler = move |_: Request, _: Arguments, socket: WebSocket| {
        let report = report.lock().unwrap_or_else(PoisonError::into_inner).take();
        async move {
            let ended: Result<(), WebSocketException> = async {
                let mut connection = socket.accept().await?;
                loop {
                    connection.receive().await?;
                }
            }
            .await;
            if let Some(report) = report {
                let _ = report.send(ended.clone());
            }
            ended
        }
    };
    let mut socket = connect(router(Raising(handler))?).await?;

    let closed = socket.close(CloseCode::GOING_AWAY, "bye").await;
    let ended = timeout(TEST_TIMEOUT, reported).await??;

    let exception = ended.err().ok_or("the handler ended without an error")?;
    assert_eq!(
        (exception.code(), exception.reason()),
        (CloseCode::GOING_AWAY, "bye")
    );
    assert_eq!(closed.code(), CloseCode::GOING_AWAY);
    Ok(())
}

#[tokio::test]
async fn a_subprotocol_the_client_did_not_ask_for_answers_500() -> TestResult {
    let (report, reported) = oneshot::channel();
    let report = Mutex::new(Some(report));
    let handler = move |_: Request, _: Arguments, socket: WebSocket| {
        let report = report.lock().unwrap_or_else(PoisonError::into_inner).take();
        async move {
            let Ok(accept) =
                WebSocketAccept::new().with_subprotocol(HeaderValue::from_static("graphql-ws"))
            else {
                return;
            };
            let accepted = socket.accept_with(accept).await;
            if let Some(report) = report {
                let _ = report.send(accepted.err());
            }
        }
    };
    let server = InProcessServer::start(router(handler)?).await?;

    let WebSocketHandshake::Denied(response) = server.connect(offering_chat()).await else {
        return Err("the handshake was accepted".into());
    };
    let handler_saw = timeout(TEST_TIMEOUT, reported).await??;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        handler_saw.map(|disconnect| disconnect.code()),
        Some(CloseCode::ABNORMAL)
    );
    Ok(())
}
