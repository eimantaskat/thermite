// ANCHOR: imports
use std::error::Error;

use thermite::http::header::RETRY_AFTER;
use thermite::{
    App, IntoResponse, Middleware, Next, Request, Response, RouteError, Server, StatusCode, get,
    routes,
};
// ANCHOR_END: imports

// ANCHOR: middleware
struct MaintenanceMiddleware {
    open_paths: Vec<String>,
    retry_after_seconds: u32,
}

impl MaintenanceMiddleware {
    fn new(open_paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            open_paths: open_paths.into_iter().map(Into::into).collect(),
            retry_after_seconds: 120,
        }
    }

    fn is_open(&self, path: &str) -> bool {
        self.open_paths.iter().any(|open| open == path)
    }
}

impl Middleware for MaintenanceMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        if self.is_open(request.uri().path()) {
            return next.run(request).await;
        }
        let mut response =
            (StatusCode::SERVICE_UNAVAILABLE, "Down for maintenance").into_response();
        response
            .headers_mut()
            .insert(RETRY_AFTER, self.retry_after_seconds.into());
        response
    }
}
// ANCHOR_END: middleware

// ANCHOR: app
#[get("/")]
async fn main_page() -> &'static str {
    "Hello World"
}

#[get("/health")]
async fn health() -> &'static str {
    "ok"
}

fn app() -> Result<App, RouteError> {
    App::new()
        .middleware(MaintenanceMiddleware::new(["/health"]))
        .routes(routes![main_page, health])
}
// ANCHOR_END: app

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn answers_only_the_open_paths() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let closed = client.get("/").send().await?;
        let open = client.get("/health").send().await?;

        assert_eq!(closed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(closed.headers()[RETRY_AFTER], "120");
        assert_eq!(open.text()?, "ok");
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test
