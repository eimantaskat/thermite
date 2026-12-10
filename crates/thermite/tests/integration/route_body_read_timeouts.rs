use std::error::Error;
use std::time::Duration;

use thermite::{App, Method, Route, RouteError, Router, Server, post, routes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::support::{RunningServer, TestResult};

const SHORT: Duration = Duration::from_millis(150);
const LONG: Duration = Duration::from_secs(5);
// a body whose second half comes this long after its head
const SLOW: Duration = Duration::from_millis(500);
const YEAR: Duration = Duration::from_hours(365 * 24);

async fn read() -> &'static str {
    "read"
}

#[post("/attribute", body_read_timeout = Duration::from_millis(150))]
async fn read_by_attribute() -> &'static str {
    "read"
}

// a body sent in two halves `pause` apart, and the status line of the answer
async fn send_slowly(
    server: &RunningServer,
    path: &str,
    pause: Duration,
) -> Result<String, Box<dyn Error>> {
    let address = server.url("").trim_start_matches("http://").to_owned();
    let (mut reader, mut writer) = TcpStream::connect(address).await?.into_split();
    // read as it comes, since writing after the server has closed may reset the connection and lose its answer
    let reading = tokio::spawn(async move {
        let mut response = Vec::new();
        let _ = reader.read_to_end(&mut response).await;
        response
    });
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\n\
         Content-Length: 4\r\nConnection: close\r\n\r\nab"
    );
    writer.write_all(head.as_bytes()).await?;
    tokio::time::sleep(pause).await;
    // the server may already have answered and closed
    let _ = writer.write_all(b"cd").await;
    let response = reading.await?;
    let response = String::from_utf8_lossy(&response);
    Ok(response.lines().next().unwrap_or_default().to_owned())
}

fn app() -> Result<App, RouteError> {
    let videos = Router::new()
        .prefix("/router")
        .body_read_timeout(SHORT)
        .routes([
            Route::new(Method::POST, "/inherited", read),
            Route::new(Method::POST, "/own", read).body_read_timeout(LONG),
        ]);
    let outer = Router::new()
        .prefix("/outer")
        .body_read_timeout(LONG)
        .include_router(
            Router::new()
                .prefix("/inner")
                .body_read_timeout(SHORT)
                .routes([Route::new(Method::POST, "/route", read)]),
        );
    App::new()
        .routes([
            Route::new(Method::POST, "/short", read).body_read_timeout(SHORT),
            Route::new(Method::POST, "/long", read).body_read_timeout(LONG),
            Route::new(Method::POST, "/off", read).body_read_timeout(None),
            Route::new(Method::POST, "/server", read),
        ])?
        .routes(routes![read_by_attribute])?
        .include_router(videos)?
        .include_router(outer)
}

#[tokio::test]
async fn a_routes_short_timeout_answers_408_where_the_servers_longer_one_waits() -> TestResult {
    let server =
        RunningServer::start_with(app()?, |server: Server| server.with_body_read_timeout(LONG))
            .await?;

    let short = send_slowly(&server, "/short", SLOW).await?;
    let attribute = send_slowly(&server, "/attribute", SLOW).await?;
    let waited = send_slowly(&server, "/server", SLOW).await?;
    let in_time = send_slowly(&server, "/short", Duration::ZERO).await?;
    server.stop().await?;

    assert_eq!(short, "HTTP/1.1 408 Request Timeout");
    assert_eq!(attribute, "HTTP/1.1 408 Request Timeout");
    assert_eq!(waited, "HTTP/1.1 200 OK");
    assert_eq!(in_time, "HTTP/1.1 200 OK");
    Ok(())
}

#[tokio::test]
async fn a_routes_longer_timeout_or_none_waits_past_the_servers() -> TestResult {
    let server = RunningServer::start_with(app()?, |server: Server| {
        server.with_body_read_timeout(SHORT)
    })
    .await?;

    let long = send_slowly(&server, "/long", SLOW).await?;
    let off = send_slowly(&server, "/off", SLOW).await?;
    let server_own = send_slowly(&server, "/server", SLOW).await?;
    server.stop().await?;

    assert_eq!(long, "HTTP/1.1 200 OK");
    assert_eq!(off, "HTTP/1.1 200 OK");
    assert_eq!(server_own, "HTTP/1.1 408 Request Timeout");
    Ok(())
}

#[tokio::test]
async fn a_routers_timeout_reaches_its_routes_the_innermost_and_the_routes_own_winning()
-> TestResult {
    let server =
        RunningServer::start_with(app()?, |server: Server| server.with_body_read_timeout(LONG))
            .await?;

    let inherited = send_slowly(&server, "/router/inherited", SLOW).await?;
    let own = send_slowly(&server, "/router/own", SLOW).await?;
    let innermost = send_slowly(&server, "/outer/inner/route", SLOW).await?;
    server.stop().await?;

    assert_eq!(inherited, "HTTP/1.1 408 Request Timeout");
    assert_eq!(own, "HTTP/1.1 200 OK");
    assert_eq!(innermost, "HTTP/1.1 408 Request Timeout");
    Ok(())
}

fn with_timeout(timeout: Duration) -> Result<App, RouteError> {
    App::new().routes([Route::new(Method::POST, "/", read).body_read_timeout(timeout)])
}

#[test]
fn a_route_takes_a_timeout_from_a_nanosecond_to_a_year() {
    assert!(with_timeout(Duration::from_nanos(1)).is_ok());
    assert!(with_timeout(YEAR).is_ok());

    for timeout in [
        Duration::ZERO,
        YEAR + Duration::from_nanos(1),
        Duration::MAX,
    ] {
        assert_eq!(
            with_timeout(timeout).err(),
            Some(RouteError::BodyReadTimeoutOutOfRange {
                method: Method::POST,
                path: "/".to_owned(),
                timeout,
                shortest: Duration::from_nanos(1),
                longest: YEAR,
            })
        );
    }
}

#[test]
fn a_routers_timeout_out_of_range_fails_as_its_routes_are_added() {
    let router = Router::new()
        .prefix("/router")
        .body_read_timeout(Duration::ZERO)
        .routes([Route::new(Method::POST, "/upload", read)]);

    let error = App::new().include_router(router).err();

    assert_eq!(
        error.map(|error| error.to_string()).as_deref(),
        Some(
            "the body read timeout of 0ns for POST `/router/upload` is outside the range it takes, 1ns to 31536000s"
        )
    );
}

#[cfg(feature = "websocket")]
mod websocket {
    use thermite::{WebSocket, WebSocketDisconnect};

    use super::*;

    async fn feed(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
        let mut connection = socket.accept().await?;
        connection.send_text("open").await
    }

    #[test]
    fn a_websocket_route_with_a_body_read_timeout_is_refused() {
        let error = App::new()
            .routes([Route::websocket("/feed", feed).body_read_timeout(SHORT)])
            .err();

        assert_eq!(
            error,
            Some(RouteError::WebSocketBodyReadTimeout {
                path: "/feed".to_owned()
            })
        );
    }

    #[test]
    fn a_routers_body_read_timeout_leaves_its_websocket_routes_as_they_are() {
        let router = Router::new()
            .body_read_timeout(SHORT)
            .websocket("/feed", feed);

        assert!(App::new().include_router(router).is_ok());
    }
}
