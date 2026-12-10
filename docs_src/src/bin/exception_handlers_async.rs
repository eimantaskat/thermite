// ANCHOR: imports
use std::error::Error;

use serde::Deserialize;
use thermite::{
    App, HttpError, Model, Path, RequestInfo, Response, RouteError, Server, StatusCode,
    exception_handlers, get, routes,
};
use tokio::sync::Mutex;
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

// ANCHOR: handler
static FAILURES: Mutex<Vec<String>> = Mutex::const_new(Vec::new());

async fn recorded_http_error(request: &RequestInfo, error: &HttpError) -> Response {
    let failure = format!("{} {}", request.uri().path(), error.status());
    FAILURES.lock().await.push(failure);
    exception_handlers::http_error(request, error)
}

fn app() -> Result<App, RouteError> {
    App::new()
        .exception_handler(recorded_http_error)
        .routes(routes![read_item])
}
// ANCHOR_END: handler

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
    async fn records_each_failure_then_answers_as_usual() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let teapot = client.get("/items/3").send().await?;
        let found = client.get("/items/1").send().await?;

        assert_eq!(teapot.status(), StatusCode::IM_A_TEAPOT);
        assert_eq!(teapot.text()?, r#"{"detail":"Nope! I don't like 3."}"#);
        assert_eq!(found.text()?, "item 1");
        assert_eq!(
            *FAILURES.lock().await,
            ["/items/3 418 I'm a teapot".to_owned()]
        );
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test
