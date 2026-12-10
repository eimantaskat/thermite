// an extractor is written the way users write one, as an async fn that may not await
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::convert::Infallible;
use std::error::Error;
use std::sync::atomic::{AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use thermite::http::header::USER_AGENT;
use thermite::{
    App, Arguments, Extension, FromRequest, Json, Method, Model, Next, Path, Request, RequestInfo,
    Route, RouteError, Server, get, routes,
};
// ANCHOR_END: imports

// ANCHOR: request_info
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[derive(Serialize, Model)]
struct Seen {
    item_id: String,
    method: String,
    path: String,
    client_host: Option<String>,
}

#[get("/items/{item_id}")]
async fn read_item(Path(ItemPath { item_id }): Path<ItemPath>, request: RequestInfo) -> Json<Seen> {
    Json(Seen {
        item_id,
        method: request.method().to_string(),
        path: request.uri().path().to_owned(),
        client_host: request.client().map(|client| client.ip().to_string()),
    })
}
// ANCHOR_END: request_info

// ANCHOR: request_id
#[derive(Clone, Copy)]
struct RequestId(i64);

#[get("/request-id")]
async fn read_request_id(Extension(RequestId(id)): Extension<RequestId>) -> String {
    format!("request {id}")
}
// ANCHOR_END: request_id

// ANCHOR: url_for
#[derive(Serialize, Model)]
struct Link {
    href: String,
}

#[get("/latest")]
async fn latest_item(request: RequestInfo) -> Result<Json<Link>, thermite::Error> {
    let href = request.url_for("read_item", [("item_id", "new arrivals")])?;
    Ok(Json(Link { href }))
}
// ANCHOR_END: url_for

// ANCHOR: named
fn home() -> Route {
    Route::new(Method::GET, "/", || async { "Welcome" }).name("home")
}

#[get("/back")]
async fn back_home(request: RequestInfo) -> Result<String, thermite::Error> {
    Ok(request.url_path_for::<&str>("home", [])?)
}
// ANCHOR_END: named

// ANCHOR: extractor
struct UserAgent(Option<String>);

impl FromRequest for UserAgent {
    type Rejection = Infallible;

    async fn from_request(request: &Request, _: &Arguments) -> Result<Self, Infallible> {
        let agent = request
            .headers()
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned);
        Ok(Self(agent))
    }
}

#[get("/agent")]
async fn read_agent(UserAgent(agent): UserAgent) -> String {
    agent.unwrap_or_else(|| "unknown".to_owned())
}
// ANCHOR_END: extractor

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    let counter = AtomicI64::new(0);
    App::new()
        .middleware(move |mut request: Request, next: Next| {
            let id = counter.fetch_add(1, Ordering::Relaxed) + 1;
            request.extensions_mut().insert(RequestId(id));
            next.run(request)
        })
        .routes(routes![
            read_item,
            read_request_id,
            latest_item,
            read_agent,
            back_home
        ])?
        .routes([home()])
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
    async fn reads_the_request_and_what_the_middleware_left_in_it() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let first = client.get("/request-id").send().await?;
        let second = client.get("/request-id").send().await?;
        let agent = client
            .get("/agent")
            .header(USER_AGENT, "curl/8.0")
            .send()
            .await?;

        assert_eq!(first.text()?, "request 1");
        assert_eq!(second.text()?, "request 2");
        assert_eq!(agent.text()?, "curl/8.0");
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use thermite::{StatusCode, TestClient};

    use super::*;

    #[tokio::test]
    async fn shows_the_request_and_the_url() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let item = client.get("/items/foo").send().await?;
        let latest = client.get("/latest").send().await?;
        let back = client.get("/back").send().await?;

        assert_eq!(
            item.text()?,
            r#"{"item_id":"foo","method":"GET","path":"/items/foo","client_host":"127.0.0.1"}"#
        );
        assert_eq!(
            latest.text()?,
            r#"{"href":"https://testserver/items/new%20arrivals"}"#
        );
        assert_eq!(back.text()?, "/");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn answers_500_when_no_middleware_set_the_id() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(App::new().routes(routes![read_request_id])?).await?;

        let response = client.get("/request-id").send().await?;

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        client.stop().await;
        Ok(())
    }
}
