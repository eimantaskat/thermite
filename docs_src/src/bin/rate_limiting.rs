// ANCHOR: imports
use std::error::Error;
use std::time::Duration;

use thermite::{App, CorsMiddleware, Method, RateLimit, Route, Router, Server, get, post, routes};
// ANCHOR_END: imports

#[get("/items")]
async fn read_items() -> &'static str {
    "items"
}

#[post("/reports")]
async fn create_report() -> &'static str {
    "report"
}

async fn login() -> &'static str {
    "logged in"
}

// ANCHOR: app
fn app() -> Result<App, Box<dyn Error>> {
    // each client: 100 requests a minute, 20 of them at once
    let everything = RateLimit::builder(100, Duration::from_secs(60))
        .burst(20)
        .build()?;
    let cors = CorsMiddleware::builder()
        .allow_origins(["https://example.com"])
        .build()?;
    Ok(App::new()
        .middleware(everything)
        // added last, CORS runs first, so a browser can read a 429 too
        .middleware(cors)
        .routes(routes![read_items])?)
}
// ANCHOR_END: app

// ANCHOR: routes
fn app_with_route_limits() -> Result<App, Box<dyn Error>> {
    let attempts = RateLimit::builder(5, Duration::from_secs(60)).build()?;
    let reports = Router::new()
        .prefix("/admin")
        .rate_limit(RateLimit::builder(10, Duration::from_secs(3600)).build()?)
        .routes(routes![create_report]);
    Ok(app()?
        .routes([Route::new(Method::POST, "/login", login).rate_limit(attempts)])?
        .include_router(reports)?)
}
// ANCHOR_END: routes

// shown on the page and used only by its test
#[cfg(test)]
// ANCHOR: key
fn by_api_key() -> Result<RateLimit, thermite::InvalidRateLimit> {
    use thermite::RateLimitKey;

    RateLimit::builder(1000, Duration::from_secs(3600))
        .key(|request| {
            request
                .headers()
                .get("x-api-key")
                .map(RateLimitKey::from)
                .or_else(|| RateLimitKey::client(request))
        })
        .build()
}
// ANCHOR_END: key

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app_with_route_limits()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::TestClient;
    use thermite::http::header::RETRY_AFTER;

    use super::*;

    #[tokio::test]
    async fn answers_429_once_the_burst_is_used() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        for _ in 0..20 {
            assert_eq!(client.get("/items").send().await?.status(), 200);
        }
        let past_burst = client.get("/items").send().await?;

        assert_eq!(past_burst.status(), 429);
        assert_eq!(past_burst.headers()[RETRY_AFTER], "1");
        assert_eq!(past_burst.text()?, r#"{"detail":"Too Many Requests"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use thermite::TestClient;
    use thermite::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, ORIGIN};

    use super::*;

    #[tokio::test]
    async fn the_login_route_allows_five_attempts_a_minute() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app_with_route_limits()?).await?;
        let mut statuses = Vec::new();

        for _ in 0..6 {
            statuses.push(client.post("/login").send().await?.status().as_u16());
        }
        let report = client.post("/admin/reports").send().await?;

        assert_eq!(statuses, [200, 200, 200, 200, 200, 429]);
        assert_eq!(report.status(), 200);
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn each_api_key_has_its_own_count() -> Result<(), Box<dyn Error>> {
        let app = App::new()
            .middleware(by_api_key()?)
            .routes(routes![read_items])?;
        let client = TestClient::start(app).await?;
        let mut statuses = Vec::new();

        for _ in 0..1000 {
            let response = client.get("/items").header("x-api-key", "a").send().await?;
            statuses.push(response.status().as_u16());
        }
        for key in ["a", "b"] {
            let response = client.get("/items").header("x-api-key", key).send().await?;
            statuses.push(response.status().as_u16());
        }
        let without_key = client.get("/items").send().await?;

        assert!(statuses[..1000].iter().all(|status| *status == 200));
        assert_eq!(statuses[1000..], [429, 200]);
        assert_eq!(without_key.status(), 200);
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_429_carries_the_cors_headers() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut statuses = Vec::new();

        for _ in 0..20 {
            let response = client.get("/items").header(ORIGIN, "https://example.com");
            statuses.push(response.send().await?.status().as_u16());
        }
        let past_burst = client
            .get("/items")
            .header(ORIGIN, "https://example.com")
            .send()
            .await?;

        assert!(statuses.iter().all(|status| *status == 200));
        assert_eq!(past_burst.status(), 429);
        assert_eq!(
            past_burst.headers()[ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://example.com"
        );
        client.stop().await;
        Ok(())
    }
}
