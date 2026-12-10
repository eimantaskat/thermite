use std::error::Error;
use std::time::Duration;

use thermite::{
    App, Hsts, HttpsRedirectMiddleware, SecurityHeadersMiddleware, Server, TrustedHostMiddleware,
    get, routes,
};

#[get("/")]
async fn main_page() -> &'static str {
    "Hello World"
}

// ANCHOR: provided
fn app() -> Result<App, Box<dyn Error>> {
    let hosts = ["example.com", "*.example.com"];
    let year = Duration::from_hours(365 * 24);
    let app = App::new()
        .middleware(HttpsRedirectMiddleware::new(hosts)?.hsts(Hsts::new(year)))
        .middleware(TrustedHostMiddleware::new(hosts)?)
        .middleware(SecurityHeadersMiddleware::new())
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
    use thermite::http::header::{
        CONTENT_SECURITY_POLICY, HOST, LOCATION, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY,
        X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
    };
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
        assert_eq!(refused.headers()[X_FRAME_OPTIONS], "DENY");
        assert_eq!(refused.text()?, "Invalid host header");
        assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            redirected.headers()[LOCATION],
            "https://api.example.com:8000/?q=1"
        );
        assert!(
            redirected
                .headers()
                .get(STRICT_TRANSPORT_SECURITY)
                .is_none()
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn adds_the_security_headers_and_hsts_to_what_the_app_answers()
    -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client.get("/").header(HOST, "example.com").send().await?;

        assert_eq!(response.text()?, "Hello World");
        assert_eq!(response.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(response.headers()[X_FRAME_OPTIONS], "DENY");
        assert_eq!(response.headers()[REFERRER_POLICY], "no-referrer");
        assert_eq!(
            response.headers()[CONTENT_SECURITY_POLICY],
            "default-src 'none'; base-uri 'none'; form-action 'none'"
        );
        assert_eq!(
            response.headers()[STRICT_TRANSPORT_SECURITY],
            "max-age=31536000"
        );
        client.stop().await;
        Ok(())
    }
}
