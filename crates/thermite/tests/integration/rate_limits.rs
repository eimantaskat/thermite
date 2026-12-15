use std::time::Duration;

use thermite::http::header::RETRY_AFTER;
use thermite::{
    App, Method, RateLimit, RateLimitKey, Route, Router, StatusCode, TestClient, TrustedProxies,
    get, routes,
};

use crate::support::{RunningServer, TestResult};

const MINUTE: Duration = Duration::from_secs(60);

#[get("/items")]
async fn read_items() -> &'static str {
    "items"
}

#[get("/users")]
async fn read_users() -> &'static str {
    "users"
}

fn per_minute(count: u32) -> Result<RateLimit, thermite::InvalidRateLimit> {
    RateLimit::builder(count, MINUTE).build()
}

async fn statuses(
    client: &TestClient,
    paths: &[&str],
) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    let mut statuses = Vec::new();
    for path in paths {
        statuses.push(client.get(*path).send().await?.status().as_u16());
    }
    Ok(statuses)
}

#[tokio::test]
async fn the_app_wide_limit_lets_the_burst_through_and_answers_429_one_past_it() -> TestResult {
    let app = App::new()
        .middleware(per_minute(3)?)
        .routes(routes![read_items])?;
    let client = TestClient::start(app).await?;

    let at_limit = statuses(&client, &["/items", "/items", "/items"]).await?;
    let past_limit = client.get("/items").send().await?;

    assert_eq!(at_limit, [200, 200, 200]);
    assert_eq!(past_limit.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(past_limit.headers()[RETRY_AFTER], "20");
    assert_eq!(past_limit.text()?, r#"{"detail":"Too Many Requests"}"#);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_app_wide_limit_counts_requests_no_route_answers() -> TestResult {
    let app = App::new()
        .middleware(per_minute(2)?)
        .routes(routes![read_items])?;
    let client = TestClient::start(app).await?;

    let answered = statuses(&client, &["/missing", "/missing", "/items"]).await?;

    assert_eq!(answered, [404, 404, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_limit_counts_only_its_route() -> TestResult {
    let app = App::new().routes([
        Route::new(Method::GET, "/items", || async { "items" }).rate_limit(per_minute(1)?),
        Route::new(Method::GET, "/users", || async { "users" }),
    ])?;
    let client = TestClient::start(app).await?;

    let answered = statuses(&client, &["/items", "/items", "/users", "/users"]).await?;

    assert_eq!(answered, [200, 429, 200, 200]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_app_wide_limit_counts_first_and_a_route_limit_counts_as_well() -> TestResult {
    let strict_app = App::new().middleware(per_minute(2)?).routes([Route::new(
        Method::GET,
        "/items",
        || async { "items" },
    )
    .rate_limit(per_minute(5)?)])?;
    let strict_route = App::new().middleware(per_minute(5)?).routes([Route::new(
        Method::GET,
        "/items",
        || async { "items" },
    )
    .rate_limit(per_minute(1)?)])?;
    let strict_app = TestClient::start(strict_app).await?;
    let strict_route = TestClient::start(strict_route).await?;

    let by_app = statuses(&strict_app, &["/items", "/items", "/items"]).await?;
    let by_route = statuses(&strict_route, &["/items", "/items"]).await?;

    assert_eq!(by_app, [200, 200, 429]);
    assert_eq!(by_route, [200, 429]);
    strict_app.stop().await;
    strict_route.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_routers_limit_is_shared_by_its_routes_and_a_routes_own_replaces_it() -> TestResult {
    let router = Router::new()
        .rate_limit(per_minute(2)?)
        .routes(routes![read_items, read_users])
        .routes([Route::new(Method::GET, "/own", || async { "own" }).rate_limit(per_minute(3)?)]);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let shared = statuses(&client, &["/items", "/users", "/items", "/users"]).await?;
    let own = statuses(&client, &["/own", "/own", "/own", "/own"]).await?;

    assert_eq!(shared, [200, 200, 429, 429]);
    assert_eq!(own, [200, 200, 200, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_innermost_routers_limit_wins() -> TestResult {
    let inner = Router::new()
        .prefix("/inner")
        .rate_limit(per_minute(1)?)
        .routes(routes![read_items]);
    let outer = Router::new()
        .rate_limit(per_minute(3)?)
        .routes(routes![read_users])
        .include_router(inner);
    let client = TestClient::start(App::new().include_router(outer)?).await?;

    let inner = statuses(&client, &["/inner/items", "/inner/items"]).await?;
    let outer = statuses(&client, &["/users", "/users", "/users", "/users"]).await?;

    assert_eq!(inner, [200, 429]);
    assert_eq!(outer, [200, 200, 200, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_custom_key_counts_each_api_key_on_its_own() -> TestResult {
    let limit = RateLimit::builder(1, MINUTE)
        .key(|request| {
            request
                .headers()
                .get("x-api-key")
                .map(RateLimitKey::from)
                .or_else(|| RateLimitKey::client(request))
        })
        .build()?;
    let client =
        TestClient::start(App::new().middleware(limit).routes(routes![read_items])?).await?;
    let mut answered = Vec::new();

    for key in ["a", "b", "a"] {
        let response = client.get("/items").header("x-api-key", key).send().await?;
        answered.push(response.status().as_u16());
    }
    let without_key = statuses(&client, &["/items", "/items"]).await?;

    assert_eq!(answered, [200, 200, 429]);
    assert_eq!(without_key, [200, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_key_function_finding_no_key_answers_500() -> TestResult {
    let limit = RateLimit::builder(1, MINUTE).key(|_| None).build()?;
    let client =
        TestClient::start(App::new().middleware(limit).routes(routes![read_items])?).await?;

    let response = client.get("/items").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    Ok(())
}

async fn forwarded_statuses(
    server: &RunningServer,
    clients: &[&str],
) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    let http = reqwest::Client::new();
    let mut statuses = Vec::new();
    for client in clients {
        let response = http
            .get(server.url("/items"))
            .header("x-forwarded-for", *client)
            .send()
            .await?;
        statuses.push(response.status().as_u16());
    }
    Ok(statuses)
}

#[tokio::test]
async fn behind_a_trusted_proxy_each_forwarded_client_is_counted_on_its_own() -> TestResult {
    let app = App::new()
        .middleware(per_minute(1)?)
        .routes(routes![read_items])?;
    let proxies = TrustedProxies::new(["127.0.0.1"])?;
    let server =
        RunningServer::start_with(app, |server| server.with_trusted_proxies(proxies)).await?;

    let answered =
        forwarded_statuses(&server, &["203.0.113.1", "203.0.113.2", "203.0.113.1"]).await?;

    assert_eq!(answered, [200, 200, 429]);
    server.stop().await
}

#[tokio::test]
async fn without_a_trusted_proxy_a_forwarded_address_is_ignored() -> TestResult {
    let app = App::new()
        .middleware(per_minute(1)?)
        .routes(routes![read_items])?;
    let server = RunningServer::start(app).await?;

    let answered = forwarded_statuses(&server, &["203.0.113.1", "203.0.113.2"]).await?;

    assert_eq!(answered, [200, 429]);
    server.stop().await
}

async fn forwarded_in_process(
    client: &TestClient,
    clients: &[&str],
) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    let mut statuses = Vec::new();
    for forwarded in clients {
        let response = client
            .get("/items")
            .header("x-forwarded-for", *forwarded)
            .send()
            .await?;
        statuses.push(response.status().as_u16());
    }
    Ok(statuses)
}

#[tokio::test]
async fn in_process_a_forwarded_client_counts_on_its_own_only_from_a_trusted_proxy() -> TestResult {
    let app = || -> Result<App, Box<dyn std::error::Error>> {
        Ok(App::new()
            .middleware(per_minute(1)?)
            .routes(routes![read_items])?)
    };
    let trusting = TestClient::start(app()?)
        .await?
        .with_trusted_proxies(TrustedProxies::new(["127.0.0.1"])?)?;
    let untrusting = TestClient::start(app()?).await?;

    let trusted =
        forwarded_in_process(&trusting, &["203.0.113.1", "203.0.113.2", "203.0.113.1"]).await?;
    let untrusted = forwarded_in_process(&untrusting, &["203.0.113.1", "203.0.113.2"]).await?;

    assert_eq!(trusted, [200, 200, 429]);
    assert_eq!(untrusted, [200, 429]);
    trusting.stop().await;
    untrusting.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_full_table_answers_a_new_client_503_and_keeps_counting_the_others() -> TestResult {
    let limit = RateLimit::builder(1, MINUTE).max_clients(2).build()?;
    let app = App::new().middleware(limit).routes(routes![read_items])?;
    let client = TestClient::start(app)
        .await?
        .with_trusted_proxies(TrustedProxies::new(["127.0.0.1"])?)?;

    let at_cap = forwarded_in_process(&client, &["203.0.113.1", "203.0.113.2"]).await?;
    let past_cap = client
        .get("/items")
        .header("x-forwarded-for", "203.0.113.3")
        .send()
        .await?;
    let counted = forwarded_in_process(&client, &["203.0.113.1"]).await?;

    assert_eq!(at_cap, [200, 200]);
    assert_eq!(past_cap.status(), StatusCode::SERVICE_UNAVAILABLE);
    let retry_after: u64 = past_cap.headers()[RETRY_AFTER].to_str()?.parse()?;
    assert!((1..=60).contains(&retry_after), "{retry_after}");
    assert_eq!(past_cap.text()?, r#"{"detail":"Service Unavailable"}"#);
    assert_eq!(counted, [429]);
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn only_a_route_with_its_own_or_its_routers_limit_lists_429() -> TestResult {
    let router = Router::new()
        .rate_limit(per_minute(1)?)
        .routes(routes![read_users]);
    let app = App::new()
        .middleware(per_minute(100)?)
        .routes([
            Route::new(Method::GET, "/items", || async { "items" }).rate_limit(per_minute(1)?),
            Route::new(Method::GET, "/open", || async { "open" }),
        ])?
        .include_router(router)?;
    let client = TestClient::start(crate::support::with_docs(app)).await?;

    let document: thermite::Value = client.get("/openapi.json").send().await?.json()?;
    let lists_429 = |path: &str| {
        document["paths"][path]["get"]["responses"]
            .get("429")
            .is_some()
    };

    assert!(lists_429("/items"));
    assert!(lists_429("/users"));
    assert!(!lists_429("/open"));
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
mod handshakes {
    use thermite::{TestWebSocketError, WebSocket};

    use super::*;

    async fn accept(socket: WebSocket) {
        let _ = socket.accept().await;
    }

    async fn handshake(client: &TestClient, path: &str) -> Result<u16, Box<dyn std::error::Error>> {
        match client.websocket(path).connect().await {
            Ok(_) => Ok(101),
            Err(TestWebSocketError::Denied(response)) => Ok(response.status().as_u16()),
            Err(error) => Err(error.into()),
        }
    }

    #[tokio::test]
    async fn the_app_wide_limit_and_a_routes_own_count_handshakes() -> TestResult {
        let app = App::new().middleware(per_minute(3)?).routes([
            Route::websocket("/limited", accept).rate_limit(per_minute(1)?),
            Route::websocket("/open", accept),
        ])?;
        let client = TestClient::start(app).await?;

        let limited = [
            handshake(&client, "/limited").await?,
            handshake(&client, "/limited").await?,
        ];
        let open = [
            handshake(&client, "/open").await?,
            handshake(&client, "/open").await?,
        ];

        assert_eq!(limited, [101, 429]);
        assert_eq!(open, [101, 429]);
        client.stop().await;
        Ok(())
    }
}
