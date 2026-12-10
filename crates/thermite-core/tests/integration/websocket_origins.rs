use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{Method, StatusCode};
use thermite_core::{
    Arguments, InProcessServer, InvalidOrigin, Request, RouteDescription, RouteError, Router,
    TrustedProxies, WebSocket, WebSocketHandshake, WebSocketOrigins,
};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WireError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::support::{RunningServer, TestResult, text_response};

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn handshake(path: &str, origin: Option<&str>) -> Request {
    let mut builder = http::Request::builder()
        .uri(path)
        .header("host", "api.example.com")
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", KEY);
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    builder.body(Bytes::new()).unwrap_or_default()
}

async fn accept(_: Request, _: Arguments, socket: WebSocket) {
    let _ = socket.accept().await;
}

fn websocket(path: &str) -> RouteDescription {
    RouteDescription::new(Method::GET, path)
}

// the status the handshake is answered with, 101 when it is accepted
async fn answer<Handler: thermite_core::RequestHandler>(
    server: &InProcessServer<Handler>,
    path: &str,
    origin: Option<&str>,
) -> StatusCode {
    match server.connect(handshake(path, origin)).await {
        WebSocketHandshake::Accepted(_) => StatusCode::SWITCHING_PROTOCOLS,
        WebSocketHandshake::Denied(response) => response.status(),
    }
}

#[tokio::test]
async fn allows_the_same_origin_and_clients_without_one_by_default() -> TestResult {
    let mut router = Router::new();
    router.websocket(websocket("/ws"), accept)?;
    let server = InProcessServer::start(router).await?;

    assert_eq!(
        answer(&server, "/ws", Some("https://api.example.com")).await,
        StatusCode::SWITCHING_PROTOCOLS
    );
    assert_eq!(
        answer(&server, "/ws", Some("http://api.example.com")).await,
        StatusCode::SWITCHING_PROTOCOLS
    );
    assert_eq!(
        answer(&server, "/ws", None).await,
        StatusCode::SWITCHING_PROTOCOLS
    );
    let WebSocketHandshake::Denied(refused) = server
        .connect(handshake("/ws", Some("https://evil.example.com")))
        .await
    else {
        return Err("a handshake from another site was accepted".into());
    };
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(refused.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(refused.body().as_bytes().is_some_and(Bytes::is_empty));
    assert_eq!(
        answer(&server, "/ws", Some("https://api.example.com/")).await,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}

#[tokio::test]
async fn a_route_keeps_its_own_origins_whether_the_routers_are_set_before_or_after() -> TestResult {
    let partner = WebSocketOrigins::listed(["https://partner.example.com"])?;
    let mut router = Router::new();
    router.websocket(websocket("/before"), accept)?;
    router.websocket(
        websocket("/own").with_websocket_origins(WebSocketOrigins::any()),
        accept,
    )?;
    router.set_websocket_origins(partner)?;
    router.websocket(websocket("/after"), accept)?;
    let server = InProcessServer::start(router).await?;

    for path in ["/before", "/after"] {
        assert_eq!(
            answer(&server, path, Some("https://partner.example.com")).await,
            StatusCode::SWITCHING_PROTOCOLS,
            "{path}"
        );
        assert_eq!(
            answer(&server, path, Some("https://api.example.com")).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        answer(&server, "/own", Some("https://evil.example.com")).await,
        StatusCode::SWITCHING_PROTOCOLS
    );
    Ok(())
}

#[tokio::test]
async fn the_origin_is_checked_before_the_handler_runs() -> TestResult {
    let ran = Arc::new(AtomicBool::new(false));
    let handler_ran = Arc::clone(&ran);
    let mut router = Router::new();
    router.websocket(
        websocket("/ws"),
        move |_: Request, _: Arguments, _: WebSocket| {
            handler_ran.store(true, Ordering::SeqCst);
            async {}
        },
    )?;
    let server = InProcessServer::start(router).await?;

    assert_eq!(
        answer(&server, "/ws", Some("https://evil.example.com")).await,
        StatusCode::FORBIDDEN
    );
    assert!(!ran.load(Ordering::SeqCst));
    Ok(())
}

#[tokio::test]
async fn origins_that_could_not_be_built_are_refused_and_leave_the_routers_as_they_were()
-> TestResult {
    let malformed = InvalidOrigin::Malformed {
        origin: "partner.example.com".to_owned(),
    };
    let mut router = Router::new();
    router.websocket(websocket("/chat"), accept)?;

    let refused = router.set_websocket_origins(WebSocketOrigins::listed(["partner.example.com"]));
    let route_refused = router.websocket(
        websocket("/own").with_websocket_origins(WebSocketOrigins::listed(["partner.example.com"])),
        accept,
    );

    assert_eq!(
        refused,
        Err(RouteError::InvalidWebSocketOrigin {
            path: None,
            error: malformed.clone(),
        })
    );
    assert_eq!(
        route_refused
            .err()
            .map(|error| error.to_string())
            .as_deref(),
        Some(
            "invalid WebSocket origins for `/own`: the WebSocket origin `partner.example.com` \
             is not an origin, which is a scheme, a host and an optional port such as \
             `https://example.com:8443`, with no path"
        )
    );
    let server = InProcessServer::start(router).await?;
    assert_eq!(
        answer(&server, "/chat", Some("https://api.example.com")).await,
        StatusCode::SWITCHING_PROTOCOLS
    );
    Ok(())
}

#[test]
fn refuses_origins_on_an_http_route() {
    let mut router = Router::new();

    let refused = router.route(
        RouteDescription::new(Method::POST, "/items")
            .with_websocket_origins(WebSocketOrigins::any()),
        |_: Request, _: Arguments| async { text_response(StatusCode::OK, "") },
    );

    let error = refused.err();
    assert_eq!(
        error,
        Some(RouteError::WebSocketOriginsOnHttpRoute {
            method: Method::POST,
            path: "/items".to_owned()
        })
    );
    assert_eq!(
        error.map(|error| error.to_string()).as_deref(),
        Some("the route POST `/items` has WebSocket origins, which only a WebSocket route has")
    );
}

async fn open_over_tcp(
    server: &RunningServer,
    origin: &str,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    open_over_tcp_with(server, origin, None).await
}

async fn open_over_tcp_with(
    server: &RunningServer,
    origin: &str,
    forwarded_proto: Option<&str>,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let stream = TcpStream::connect(server.address).await?;
    let mut request = format!("ws://{}/ws", server.address).into_client_request()?;
    request.headers_mut().insert("origin", origin.parse()?);
    if let Some(proto) = forwarded_proto {
        request
            .headers_mut()
            .insert("x-forwarded-proto", proto.parse()?);
    }
    match tokio_tungstenite::client_async(request, stream).await {
        Ok((_, response)) => Ok(response.status()),
        Err(WireError::Http(response)) => Ok(response.status()),
        Err(error) => Err(error.into()),
    }
}

#[tokio::test]
async fn checks_the_origin_against_the_host_a_real_client_sends() -> TestResult {
    let mut router = Router::new();
    router.websocket(websocket("/ws"), accept)?;
    let server = RunningServer::start(router).await?;

    let same = open_over_tcp(&server, &format!("http://{}", server.address)).await?;
    let other_port = format!("http://127.0.0.1:{}", server.address.port().wrapping_add(1));
    let cross = open_over_tcp(&server, &other_port).await?;

    assert_eq!(same, StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(cross, StatusCode::FORBIDDEN);
    server.stop().await
}

#[tokio::test]
async fn behind_a_trusted_proxy_over_https_the_same_origin_is_an_https_page() -> TestResult {
    let mut router = Router::new();
    router.websocket(websocket("/ws"), accept)?;
    let trusted = TrustedProxies::new(["127.0.0.1"])?;
    let server =
        RunningServer::start_configured(|server| server.with_trusted_proxies(trusted), router)
            .await?;
    let host = server.address;

    let secure_page =
        open_over_tcp_with(&server, &format!("https://{host}"), Some("https")).await?;
    let plain_page = open_over_tcp_with(&server, &format!("http://{host}"), Some("https")).await?;
    let over_http = open_over_tcp_with(&server, &format!("http://{host}"), Some("http")).await?;

    assert_eq!(secure_page, StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(plain_page, StatusCode::FORBIDDEN);
    assert_eq!(over_http, StatusCode::SWITCHING_PROTOCOLS);
    server.stop().await
}

#[tokio::test]
async fn a_forwarded_scheme_from_an_untrusted_peer_changes_nothing() -> TestResult {
    let mut router = Router::new();
    router.websocket(websocket("/ws"), accept)?;
    let server = RunningServer::start(router).await?;

    let http_page = open_over_tcp_with(
        &server,
        &format!("http://{}", server.address),
        Some("https"),
    )
    .await?;

    assert_eq!(http_page, StatusCode::SWITCHING_PROTOCOLS);
    server.stop().await
}
