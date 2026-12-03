use std::time::Duration;

use http::header::{HOST, LOCATION, STRICT_TRANSPORT_SECURITY};
use serde::Deserialize;
#[cfg(feature = "openapi")]
use thermite::{ApiServer, Value};
use thermite::{
    App, Error, Hsts, HttpsRedirectMiddleware, InvalidHostPattern, InvalidHsts, Model, Path,
    RequestInfo, StatusCode, TestClient, TrustedHostMiddleware, TrustedProxies, get, routes,
};
#[cfg(feature = "websocket")]
use thermite::{TestWebSocketError, WebSocket, WebSocketDisconnect, websocket};

use crate::support::{RunningServer, TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[get("/items/{item_id}")]
async fn read_item(Path(item): Path<ItemPath>, request: RequestInfo) -> Result<String, Error> {
    #[cfg(feature = "websocket")]
    let chat = format!(" {}", request.url_for("chat", [("room", "lobby")])?);
    #[cfg(not(feature = "websocket"))]
    let chat = String::new();
    Ok(format!(
        "{} {} {} {}{chat} {}",
        request.root_path(),
        request.url(),
        request.base_url(),
        request.url_for("read_item", [("item_id", &item.item_id)])?,
        request
            .client()
            .map(|client| client.to_string())
            .unwrap_or_default(),
    ))
}

#[cfg(feature = "websocket")]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct RoomPath {
    room: String,
}

#[cfg(feature = "websocket")]
#[websocket("/rooms/{room}")]
async fn chat(socket: WebSocket, Path(room): Path<RoomPath>) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    connection.send_text(room.room).await
}

fn app() -> Result<App, thermite::RouteError> {
    let app = App::new().routes(routes![read_item])?;
    #[cfg(feature = "websocket")]
    let app = app.routes(routes![chat])?;
    Ok(app)
}

// the chat route's URL, which the item route writes only in a build with WebSocket routes
fn with_chat(url: &str) -> &str {
    if cfg!(feature = "websocket") { url } else { "" }
}

#[tokio::test]
async fn a_root_path_goes_in_front_of_the_urls_and_the_docs_links() -> TestResult {
    let app = app()?;
    #[cfg(feature = "openapi")]
    let app = app.server(ApiServer::new("https://stag.example.com"));
    let client = TestClient::start(with_docs(app))
        .await?
        .with_root_path("/api/v1/");

    let item = client.get("/items/5?q=1").send().await?;

    assert_eq!(
        item.text()?,
        format!(
            "/api/v1 https://testserver/api/v1/items/5?q=1 https://testserver/api/v1/ \
             https://testserver/api/v1/items/5{} 127.0.0.1:50000",
            with_chat(" wss://testserver/api/v1/rooms/lobby")
        )
    );
    #[cfg(feature = "openapi")]
    {
        let document: Value = client.get("/openapi.json").send().await?.json()?;
        #[cfg(feature = "docs-ui")]
        {
            let response = client.get("/docs").send().await?;
            let swagger = response.text()?;
            assert!(swagger.contains(r#"data-openapi-url="/api/v1/openapi.json""#));
            assert!(swagger.contains(r#"src="/api/v1/docs/swagger-ui-bundle."#));
        }
        assert_eq!(
            document["servers"],
            serde_json::json!([{ "url": "/api/v1" }, { "url": "https://stag.example.com" }])
        );
    }
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn the_root_path_can_stay_out_of_the_servers() -> TestResult {
    let client = TestClient::start(with_docs(app()?.without_root_path_in_servers()))
        .await?
        .with_root_path("/api");

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    assert_eq!(document.get("servers"), None);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_trusted_proxy_names_the_client_and_scheme() -> TestResult {
    let proxies = TrustedProxies::new(["127.0.0.1", "::1"])?;
    let server = RunningServer::start_with(app()?, |server| {
        server.with_root_path("/api").with_trusted_proxies(proxies)
    })
    .await?;

    let text = reqwest::Client::new()
        .get(server.url("/items/5"))
        .header(HOST, "example.com")
        .header("x-forwarded-for", "1.2.3.4, 10.0.0.1")
        .header("x-forwarded-proto", "https")
        .send()
        .await?
        .text()
        .await?;

    assert_eq!(
        text,
        format!(
            "/api https://example.com/api/items/5 https://example.com/api/ \
             https://example.com/api/items/5{} 10.0.0.1:0",
            with_chat(" wss://example.com/api/rooms/lobby")
        )
    );
    server.stop().await
}

#[tokio::test]
async fn the_server_believes_no_proxy_by_default() -> TestResult {
    let server = RunningServer::start(app()?).await?;

    let text = reqwest::Client::new()
        .get(server.url("/items/5"))
        .header(HOST, "example.com")
        .header("x-forwarded-for", "1.2.3.4")
        .header("x-forwarded-proto", "https")
        .send()
        .await?
        .text()
        .await?;

    assert!(
        text.starts_with(" http://example.com/items/5 ") && text.contains(" 127.0.0.1:"),
        "{text}"
    );
    server.stop().await
}

#[tokio::test]
async fn trusted_host_refuses_other_hosts_websockets_included() -> TestResult {
    let allowed =
        TestClient::start(app()?.middleware(TrustedHostMiddleware::new(["testserver"])?)).await?;
    let refusing =
        TestClient::start(app()?.middleware(TrustedHostMiddleware::new(["example.com"])?)).await?;

    let passed = allowed.get("/items/5").send().await?;
    let refused = refusing.get("/items/5").send().await?;

    assert_eq!(passed.status(), StatusCode::OK);
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(refused.text()?, "Invalid host header");
    #[cfg(feature = "websocket")]
    {
        let mut socket = allowed.websocket("/rooms/lobby").connect().await?;
        let denied = refusing.websocket("/rooms/lobby").connect().await;

        assert_eq!(socket.receive_text().await?, "lobby");
        let Err(TestWebSocketError::Denied(denial)) = denied else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(denial.status(), StatusCode::BAD_REQUEST);
    }
    allowed.stop().await;
    refusing.stop().await;
    Ok(())
}

#[test]
fn host_middlewares_refuse_host_lists_that_cannot_match_when_built() {
    let no_hosts: [&str; 0] = [];
    let empty_host = ["example.com", ""];

    assert_eq!(
        TrustedHostMiddleware::new(no_hosts).err(),
        Some(InvalidHostPattern::NoHosts)
    );
    assert_eq!(
        HttpsRedirectMiddleware::new(no_hosts).err(),
        Some(InvalidHostPattern::NoHosts)
    );
    assert_eq!(
        TrustedHostMiddleware::new(empty_host).err(),
        Some(InvalidHostPattern::EmptyPattern)
    );
    assert_eq!(
        HttpsRedirectMiddleware::new(empty_host).err(),
        Some(InvalidHostPattern::EmptyPattern)
    );
    assert_eq!(
        HttpsRedirectMiddleware::new(["example.com:8000"]).err(),
        Some(InvalidHostPattern::NotAHost {
            pattern: "example.com:8000".to_owned()
        })
    );
}

#[tokio::test]
async fn https_redirect_sends_plain_requests_and_handshakes_to_their_secure_scheme() -> TestResult {
    let client =
        TestClient::start(app()?.middleware(HttpsRedirectMiddleware::new(["testserver"])?))
            .await?
            .with_base_url("http://testserver")
            .with_root_path("/api");

    let redirected = client
        .get("/items/5?q=1")
        .follow_redirects(false)
        .send()
        .await?;

    assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        redirected.headers()[LOCATION],
        "https://testserver/api/items/5?q=1"
    );
    #[cfg(feature = "websocket")]
    {
        let denied = client.websocket("/rooms/lobby").connect().await;

        let Err(TestWebSocketError::Denied(denial)) = denied else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(
            denial.headers()[LOCATION],
            "wss://testserver/api/rooms/lobby"
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn https_redirect_answers_400_to_a_host_it_does_not_list_websockets_included() -> TestResult {
    let client =
        TestClient::start(app()?.middleware(HttpsRedirectMiddleware::new(["example.com"])?))
            .await?
            .with_base_url("http://testserver");

    let refused = client
        .get("/items/5")
        .follow_redirects(false)
        .send()
        .await?;
    let listed = client
        .get("/items/5")
        .header(HOST, "example.com")
        .follow_redirects(false)
        .send()
        .await?;

    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(refused.text()?, "Invalid host header");
    assert!(refused.headers().get(LOCATION).is_none());
    assert_eq!(listed.headers()[LOCATION], "https://example.com/items/5");
    #[cfg(feature = "websocket")]
    {
        let denied = client.websocket("/rooms/lobby").connect().await;

        let Err(TestWebSocketError::Denied(denial)) = denied else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(denial.status(), StatusCode::BAD_REQUEST);
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn https_redirect_lets_through_what_a_trusted_proxy_says_is_https() -> TestResult {
    let hsts = Hsts::new(Duration::from_hours(1));
    let server = RunningServer::start_with(
        app()?.middleware(HttpsRedirectMiddleware::new(["127.0.0.1"])?.hsts(hsts)),
        |server| server.with_trusted_proxies(TrustedProxies::any()),
    )
    .await?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let secure = client
        .get(server.url("/items/5"))
        .header("x-forwarded-proto", "https")
        .send()
        .await?;
    let plain = client.get(server.url("/items/5")).send().await?;

    assert_eq!(secure.status(), StatusCode::OK);
    assert_eq!(secure.headers()[STRICT_TRANSPORT_SECURITY], "max-age=3600");
    assert_eq!(plain.status(), StatusCode::TEMPORARY_REDIRECT);
    assert!(plain.headers().get(STRICT_TRANSPORT_SECURITY).is_none());
    server.stop().await
}

#[tokio::test]
async fn https_redirect_sends_hsts_on_what_it_lets_through_only() -> TestResult {
    let with_hsts = || -> Result<App, Box<dyn std::error::Error>> {
        let year = Duration::from_hours(365 * 24);
        let hsts = Hsts::new(year).include_subdomains().preload()?;
        Ok(app()?.middleware(HttpsRedirectMiddleware::new(["testserver"])?.hsts(hsts)))
    };
    let client = TestClient::start(with_hsts()?).await?;
    let plain = TestClient::start(with_hsts()?)
        .await?
        .with_base_url("http://testserver");
    let expected = "max-age=31536000; includeSubDomains; preload";

    let item = client.get("/items/5").send().await?;
    let missing = client.get("/users").send().await?;
    let redirected = plain.get("/items/5").follow_redirects(false).send().await?;
    let refused = plain
        .get("/items/5")
        .header(HOST, "evil.com")
        .send()
        .await?;

    assert_eq!(item.headers()[STRICT_TRANSPORT_SECURITY], expected);
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()[STRICT_TRANSPORT_SECURITY], expected);
    #[cfg(feature = "websocket")]
    {
        let socket = client.websocket("/rooms/lobby").connect().await?;
        assert_eq!(socket.headers()[STRICT_TRANSPORT_SECURITY], expected);
    }
    assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
    assert!(
        redirected
            .headers()
            .get(STRICT_TRANSPORT_SECURITY)
            .is_none()
    );
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(refused.headers().get(STRICT_TRANSPORT_SECURITY).is_none());
    client.stop().await;
    plain.stop().await;
    Ok(())
}

#[test]
fn hsts_refuses_preload_under_a_year_or_without_subdomains() {
    let year = Duration::from_hours(365 * 24);
    let short = Duration::from_secs(365 * 24 * 60 * 60 - 1);

    assert!(Hsts::new(year).include_subdomains().preload().is_ok());
    assert_eq!(
        Hsts::new(short).include_subdomains().preload(),
        Err(InvalidHsts::MaxAgeTooShort { max_age: short })
    );
    assert_eq!(
        Hsts::new(year).preload(),
        Err(InvalidHsts::SubdomainsNotIncluded)
    );
}
