// ANCHOR: imports
use std::error::Error;

use thermite::{
    App, FileResponse, HttpError, IntoResponse, RequestInfo, Response, RouteError, Server,
    StatusCode, exception_handlers, get, routes,
};
// ANCHOR_END: imports

// ANCHOR: handler
fn not_found_page(request: &RequestInfo, error: &HttpError) -> Response {
    if error.status() == StatusCode::NOT_FOUND {
        (
            StatusCode::NOT_FOUND,
            FileResponse::new("pages/not-found.html"),
        )
            .into_response()
    } else {
        exception_handlers::http_error(request, error)
    }
}
// ANCHOR_END: handler

#[get("/")]
async fn main_page() -> &'static str {
    "Welcome"
}

fn app() -> Result<App, RouteError> {
    Ok(App::new()
        .routes(routes![main_page])?
        .exception_handler(not_found_page))
}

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
    use thermite::http::header::CONTENT_TYPE;

    use super::*;

    #[tokio::test]
    async fn answers_an_unknown_path_with_the_page() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let found = client.get("/").send().await?;
        let missing = client.get("/missing").send().await?;
        let not_allowed = client.post("/").send().await?;

        assert_eq!(found.text()?, "Welcome");
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(missing.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(missing.text()?.contains("There is nothing here."));
        assert_eq!(not_allowed.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(not_allowed.text()?, r#"{"detail":"Method Not Allowed"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test
