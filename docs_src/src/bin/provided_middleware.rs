use std::error::Error;

use thermite::{App, HttpsRedirectMiddleware, Server, TrustedHostMiddleware, get, routes};

#[get("/")]
async fn main_page() -> &'static str {
    "Hello World"
}

// ANCHOR: provided
fn app() -> Result<App, Box<dyn Error>> {
    let app = App::new()
        .middleware(HttpsRedirectMiddleware::new())
        .middleware(TrustedHostMiddleware::new([
            "example.com",
            "*.example.com",
        ])?)
        .routes(routes![main_page])?;
    Ok(app)
}
// ANCHOR_END: provided

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// the page describes these answers
#[cfg(test)]
mod tests {
    use thermite::http::header::{HOST, LOCATION};
    use thermite::{StatusCode, TestClient};

    use super::*;

    #[tokio::test]
    async fn checks_the_host_then_redirects_to_https() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?)
            .await?
            .with_base_url("http://testserver");

        let refused = client.get("/").send().await?;
        let redirected = client
            .get("/?q=1")
            .header(HOST, "api.example.com:8000")
            .follow_redirects(false)
            .send()
            .await?;

        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(refused.text()?, "Invalid host header");
        assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            redirected.headers()[LOCATION],
            "https://api.example.com:8000/?q=1"
        );
        client.stop().await;
        Ok(())
    }
}
