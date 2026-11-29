// ANCHOR: imports
use std::error::Error;

use serde::Deserialize;
use thermite::{
    App, HttpError, Model, Path, RequestInfo, RequestValidationError, Response, RouteError, Server,
    StatusCode, exception_handlers, get, routes,
};
// ANCHOR_END: imports

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: i64,
}

#[get("/items/{item_id}")]
async fn read_item(Path(ItemPath { item_id }): Path<ItemPath>) -> Result<String, HttpError> {
    if item_id == 3 {
        return Err(HttpError::new(
            StatusCode::IM_A_TEAPOT,
            "Nope! I don't like 3.",
        ));
    }
    Ok(format!("item {item_id}"))
}

// ANCHOR: reuse
fn logged_http_error(request: &RequestInfo, error: &HttpError) -> Response {
    tracing::warn!(path = request.uri().path(), %error, "an HTTP error");
    exception_handlers::http_error(request, error)
}

fn logged_validation_error(request: &RequestInfo, error: &RequestValidationError) -> Response {
    tracing::warn!(path = request.uri().path(), %error, "the client sent invalid data");
    exception_handlers::request_validation_error(request, error)
}

fn app() -> Result<App, RouteError> {
    App::new()
        .exception_handler(logged_http_error)
        .exception_handler(logged_validation_error)
        .routes(routes![read_item])
}
// ANCHOR_END: reuse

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
    async fn answers_as_the_default_handlers_do() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let found = client.get("/items/1").send().await?;
        let teapot = client.get("/items/3").send().await?;
        let invalid = client.get("/items/foo").send().await?;

        assert_eq!(found.text()?, "item 1");
        assert_eq!(teapot.status(), StatusCode::IM_A_TEAPOT);
        assert_eq!(teapot.text()?, r#"{"detail":"Nope! I don't like 3."}"#);
        assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            invalid
                .text()?
                .starts_with(r#"{"detail":[{"type":"int_parsing","#)
        );
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test
