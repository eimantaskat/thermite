use std::time::Duration;

use thermite::{
    App, CloseCode, Method, Route, RouteError, Router, TestClient, TestWebSocket, WebSocket,
    WebSocketDisconnect, WebSocketLimits, WebSocketSetting, routes, websocket,
};
use tokio::time::timeout;

use crate::support::TestResult;

const SHORT: Duration = Duration::from_millis(50);

async fn echo(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    loop {
        let text = connection.receive_text().await?;
        connection.send_text(text).await?;
    }
}

async fn read() -> &'static str {
    "read"
}

fn size(bytes: usize) -> WebSocketLimits {
    WebSocketLimits::default().with_message_size_limit(bytes)
}

// the largest text the route echoes, found by sending one byte more until it closes with 1009
async fn largest_echoed(
    client: &TestClient,
    path: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    for length in 1..=16 {
        let mut socket = client.websocket(path).connect().await?;
        socket.send_text("a".repeat(length)).await?;
        if let Err(closed) = socket.receive_text().await {
            assert_eq!(closed.code(), CloseCode::MESSAGE_TOO_BIG);
            return Ok(length - 1);
        }
    }
    Err("no limit under 16 bytes".into())
}

async fn closed(socket: &mut TestWebSocket) -> Result<CloseCode, Box<dyn std::error::Error>> {
    let received = timeout(Duration::from_secs(5), socket.receive()).await?;
    Ok(received.err().ok_or("still open")?.code())
}

#[tokio::test]
async fn the_apps_websocket_limits_hold_for_routes_added_before_or_after() -> TestResult {
    let app = App::new()
        .websocket("/before", echo)?
        .websocket_limits(size(4))?
        .websocket("/after", echo)?;
    let client = TestClient::start(app).await?;

    assert_eq!(largest_echoed(&client, "/before").await?, 4);
    assert_eq!(largest_echoed(&client, "/after").await?, 4);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_takes_each_limit_from_itself_then_its_routers_then_the_app() -> TestResult {
    let inner = Router::new()
        .prefix("/inner")
        .websocket_limits(size(6))
        .routes([
            Route::websocket("/own", echo).websocket_limits(size(7)),
            Route::websocket("/router", echo),
        ]);
    let outer = Router::new()
        .prefix("/outer")
        .websocket_limits(size(5).with_idle_timeout(SHORT * 4))
        .websocket("/router", echo)
        .include_router(inner);
    let app = App::new()
        .websocket_limits(size(4).with_ping_interval(None))?
        .websocket("/app", echo)?
        .include_router(outer)?;
    let client = TestClient::start(app).await?;

    assert_eq!(largest_echoed(&client, "/app").await?, 4);
    assert_eq!(largest_echoed(&client, "/outer/router").await?, 5);
    assert_eq!(largest_echoed(&client, "/outer/inner/router").await?, 6);
    assert_eq!(largest_echoed(&client, "/outer/inner/own").await?, 7);
    // the inner router sets only a size, so the idle timeout is the outer router's
    let mut quiet = client.websocket("/outer/inner/own").connect().await?;
    assert_eq!(closed(&mut quiet).await?, CloseCode::GOING_AWAY);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_routers_websocket_limits_leave_its_http_routes_as_they_are() -> TestResult {
    let router = Router::new()
        .websocket_limits(size(4))
        .route(Method::GET, "/page", read);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let response = client.get("/page").send().await?;

    assert_eq!(response.text()?, "read");
    client.stop().await;
    Ok(())
}

#[test]
fn an_http_route_with_websocket_limits_is_refused() {
    let added =
        App::new().routes([Route::new(Method::GET, "/page", read).websocket_limits(size(4))]);

    assert!(matches!(
        added,
        Err(RouteError::WebSocketLimitsOnHttpRoute { method, path })
            if method == Method::GET && path == "/page"
    ));
}

#[test]
fn a_timeout_out_of_range_is_refused_where_it_is_set() {
    let zero = WebSocketLimits::default().with_ping_interval(Duration::ZERO);

    let on_the_app = App::new().websocket_limits(zero);
    let on_a_route = App::new().routes([Route::websocket("/feed", echo).websocket_limits(zero)]);
    let on_a_router = App::new().include_router(
        Router::new()
            .prefix("/feeds")
            .websocket_limits(zero)
            .websocket("/one", echo),
    );

    assert!(matches!(
        on_the_app,
        Err(RouteError::WebSocketTimeoutOutOfRange {
            path: None,
            setting: WebSocketSetting::PingInterval,
            ..
        })
    ));
    assert!(matches!(
        on_a_route,
        Err(RouteError::WebSocketTimeoutOutOfRange { path: Some(path), .. }) if path == "/feed"
    ));
    assert!(matches!(
        on_a_router,
        Err(RouteError::WebSocketTimeoutOutOfRange { path: None, .. })
    ));
}

#[test]
fn a_router_timeout_out_of_range_is_refused_though_no_route_takes_it() {
    let zero = WebSocketLimits::default().with_idle_timeout(Duration::ZERO);
    let own = WebSocketLimits::default().with_idle_timeout(Duration::from_secs(1));

    let http_only = App::new().include_router(Router::new().websocket_limits(zero).route(
        Method::GET,
        "/page",
        read,
    ));
    let overridden = App::new().include_router(
        Router::new()
            .websocket_limits(zero)
            .routes([Route::websocket("/feed", echo).websocket_limits(own)]),
    );
    let nested = App::new().include_router(
        Router::new()
            .prefix("/outer")
            .include_router(Router::new().websocket_limits(zero)),
    );
    let empty = App::new().include_router(Router::new());

    for refused in [http_only, overridden, nested] {
        assert!(matches!(
            refused,
            Err(RouteError::WebSocketTimeoutOutOfRange {
                path: None,
                setting: WebSocketSetting::IdleTimeout,
                ..
            })
        ));
    }
    assert!(empty.is_ok());
}

#[tokio::test]
async fn a_client_that_answers_no_ping_is_dropped() -> TestResult {
    let limits = WebSocketLimits::default()
        .with_ping_interval(SHORT)
        .with_ping_timeout(SHORT);
    let app = App::new().routes([Route::websocket("/feed", echo).websocket_limits(limits)])?;
    let client = TestClient::start(app).await?;
    let mut socket = client.websocket("/feed").connect().await?;

    // the test client answers pings only while it reads
    tokio::time::sleep(SHORT * 6).await;

    assert_eq!(closed(&mut socket).await?, CloseCode::ABNORMAL);
    client.stop().await;
    Ok(())
}

#[websocket("/small", websocket_limits = WebSocketLimits::default().with_message_size_limit(3))]
async fn small_echo(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    echo(socket).await
}

#[tokio::test]
async fn the_websocket_attribute_takes_websocket_limits() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![small_echo])?).await?;

    assert_eq!(largest_echoed(&client, "/small").await?, 3);
    client.stop().await;
    Ok(())
}
