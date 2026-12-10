use thermite::{
    App, InvalidOrigin, Method, Route, RouteError, Router, StatusCode, TestClient,
    TestWebSocketError, WebSocket, WebSocketDisconnect, WebSocketOrigins, routes, websocket,
};

use crate::support::TestResult;

async fn accept(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    socket.accept().await?;
    Ok(())
}

async fn read() -> &'static str {
    "read"
}

fn partner() -> Result<WebSocketOrigins, InvalidOrigin> {
    WebSocketOrigins::listed(["https://partner.example.com"])
}

// the status the handshake from `origin` is answered with, 101 when it is accepted
async fn answer(
    client: &TestClient,
    path: &str,
    origin: Option<&str>,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let mut request = client.websocket(path);
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    match request.connect().await {
        Ok(_) => Ok(StatusCode::SWITCHING_PROTOCOLS),
        Err(TestWebSocketError::Denied(response)) => Ok(response.status()),
        Err(error) => Err(error.into()),
    }
}

#[tokio::test]
async fn the_test_client_connects_from_the_same_origin_or_from_no_page() -> TestResult {
    let client = TestClient::start(App::new().websocket("/ws", accept)?).await?;

    assert_eq!(
        answer(&client, "/ws", None).await?,
        StatusCode::SWITCHING_PROTOCOLS
    );
    assert_eq!(
        answer(&client, "/ws", Some("https://testserver")).await?,
        StatusCode::SWITCHING_PROTOCOLS
    );
    assert_eq!(
        answer(&client, "/ws", Some("https://evil.example.com")).await?,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        answer(&client, "/ws", Some("null")).await?,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        answer(&client, "/ws", Some("testserver")).await?,
        StatusCode::BAD_REQUEST
    );
    let two_hosts = client
        .websocket("/ws")
        .header("host", "testserver")
        .header("host", "evil.example.com")
        .header("origin", "https://testserver")
        .connect()
        .await;
    let Err(TestWebSocketError::Denied(refused)) = two_hosts else {
        return Err("a handshake with two Host headers was accepted".into());
    };
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_apps_origins_hold_for_routes_added_before_or_after() -> TestResult {
    let app = App::new()
        .websocket("/before", accept)?
        .websocket_origins(partner())?
        .websocket("/after", accept)?;
    let client = TestClient::start(app).await?;

    for path in ["/before", "/after"] {
        assert_eq!(
            answer(&client, path, Some("https://partner.example.com")).await?,
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            answer(&client, path, Some("https://testserver")).await?,
            StatusCode::FORBIDDEN
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_takes_its_own_origins_then_the_innermost_routers_then_the_apps() -> TestResult {
    let inner = Router::new()
        .prefix("/inner")
        .websocket_origins(WebSocketOrigins::listed(["https://inner.example.com"]))
        .routes([
            Route::websocket("/own", accept).websocket_origins(WebSocketOrigins::any()),
            Route::websocket("/router", accept),
        ]);
    let outer = Router::new()
        .prefix("/outer")
        .websocket_origins(WebSocketOrigins::listed(["https://outer.example.com"]))
        .websocket("/router", accept)
        .include_router(inner);
    let app = App::new()
        .websocket_origins(partner())?
        .websocket("/app", accept)?
        .include_router(outer)?;
    let client = TestClient::start(app).await?;

    let allowed = [
        ("/app", "https://partner.example.com"),
        ("/outer/router", "https://outer.example.com"),
        ("/outer/inner/router", "https://inner.example.com"),
        ("/outer/inner/own", "https://evil.example.com"),
    ];
    let refused = [
        ("/app", "https://outer.example.com"),
        ("/outer/router", "https://partner.example.com"),
        ("/outer/inner/router", "https://outer.example.com"),
        ("/outer/inner/router", "https://partner.example.com"),
    ];
    for (path, origin) in allowed {
        assert_eq!(
            answer(&client, path, Some(origin)).await?,
            StatusCode::SWITCHING_PROTOCOLS,
            "{path} from {origin}"
        );
    }
    for (path, origin) in refused {
        assert_eq!(
            answer(&client, path, Some(origin)).await?,
            StatusCode::FORBIDDEN,
            "{path} from {origin}"
        );
    }
    client.stop().await;
    Ok(())
}

#[websocket(
    "/attribute",
    websocket_origins = WebSocketOrigins::listed(["https://partner.example.com"])
)]
async fn from_the_partner(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    socket.accept().await?;
    Ok(())
}

#[tokio::test]
async fn the_websocket_attribute_takes_the_routes_origins() -> TestResult {
    let client = TestClient::start(App::new().routes(routes![from_the_partner])?).await?;

    assert_eq!(
        answer(&client, "/attribute", Some("https://partner.example.com")).await?,
        StatusCode::SWITCHING_PROTOCOLS
    );
    assert_eq!(
        answer(&client, "/attribute", Some("https://testserver")).await?,
        StatusCode::FORBIDDEN
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_routers_origins_leave_its_http_routes_alone() -> TestResult {
    let router = Router::new()
        .websocket_origins(partner())
        .route(Method::GET, "/items", read)
        .websocket("/ws", accept);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let response = client
        .get("/items")
        .header("origin", "https://evil.example.com")
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        answer(&client, "/ws", Some("https://evil.example.com")).await?,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        answer(&client, "/ws", Some("https://partner.example.com")).await?,
        StatusCode::SWITCHING_PROTOCOLS
    );
    client.stop().await;
    Ok(())
}

#[test]
fn an_http_route_with_origins_of_its_own_is_refused() {
    let refused = App::new()
        .routes([Route::new(Method::GET, "/items", read).websocket_origins(partner())])
        .err();

    assert_eq!(
        refused,
        Some(RouteError::WebSocketOriginsOnHttpRoute {
            method: Method::GET,
            path: "/items".to_owned()
        })
    );
}

#[websocket(
    "/malformed",
    websocket_origins = WebSocketOrigins::same_origin().with("partner.example.com")
)]
async fn from_a_malformed_origin(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    socket.accept().await?;
    Ok(())
}

#[test]
fn an_origin_that_could_not_be_built_is_refused_when_the_route_is_added() {
    let malformed = InvalidOrigin::Malformed {
        origin: "partner.example.com".to_owned(),
    };
    let attribute = App::new().routes(routes![from_a_malformed_origin]).err();
    let built = App::new()
        .routes([Route::websocket("/chat", accept)
            .websocket_origins(WebSocketOrigins::listed(["partner.example.com"]))])
        .err();
    let added_to_any = App::new()
        .routes([Route::websocket("/chat", accept)
            .websocket_origins(WebSocketOrigins::any().with("https://partner.example.com"))])
        .err();

    assert_eq!(
        attribute,
        Some(RouteError::InvalidWebSocketOrigin {
            path: Some("/malformed".to_owned()),
            error: malformed.clone(),
        })
    );
    assert_eq!(
        built,
        Some(RouteError::InvalidWebSocketOrigin {
            path: Some("/chat".to_owned()),
            error: malformed,
        })
    );
    assert_eq!(
        added_to_any.map(|error| error.to_string()).as_deref(),
        Some(
            "invalid WebSocket origins for `/chat`: the WebSocket origin \
             `https://partner.example.com` is added to any origin, which already allows it; \
             list the origins instead"
        )
    );
}

#[test]
fn a_later_valid_origin_does_not_hide_one_that_could_not_be_built() {
    let malformed = || WebSocketOrigins::listed(["partner.example.com"]);
    let route = Route::websocket("/chat", accept)
        .websocket_origins(malformed())
        .websocket_origins(partner());
    let router = Router::new()
        .websocket_origins(malformed())
        .websocket_origins(partner());

    assert!(matches!(
        App::new().routes([route]),
        Err(RouteError::InvalidWebSocketOrigin { .. })
    ));
    assert!(matches!(
        App::new().include_router(router),
        Err(RouteError::InvalidWebSocketOrigin { path: None, .. })
    ));
}

#[test]
fn a_router_or_app_given_an_origin_that_could_not_be_built_is_refused() {
    let malformed = || WebSocketOrigins::listed(["partner.example.com"]);
    let refusal = Some(RouteError::InvalidWebSocketOrigin {
        path: None,
        error: InvalidOrigin::Malformed {
            origin: "partner.example.com".to_owned(),
        },
    });
    // refused whether or not the router has a WebSocket route
    let empty_router = Router::new().websocket_origins(malformed());
    let http_router =
        Router::new()
            .websocket_origins(malformed())
            .route(Method::GET, "/items", read);
    let nested = Router::new().include_router(Router::new().websocket_origins(malformed()));

    assert_eq!(App::new().include_router(empty_router).err(), refusal);
    assert_eq!(App::new().include_router(http_router).err(), refusal);
    assert_eq!(App::new().include_router(nested).err(), refusal);
    assert_eq!(App::new().websocket_origins(malformed()).err(), refusal);
    assert_eq!(
        refusal.map(|error| error.to_string()).as_deref(),
        Some(
            "invalid WebSocket origins: the WebSocket origin `partner.example.com` is not an \
             origin, which is a scheme, a host and an optional port such as \
             `https://example.com:8443`, with no path"
        )
    );
}

#[test]
fn a_malformed_origin_is_refused_when_it_is_given() {
    assert_eq!(
        WebSocketOrigins::listed(["partner.example.com"]),
        Err(InvalidOrigin::Malformed {
            origin: "partner.example.com".to_owned()
        })
    );
}
