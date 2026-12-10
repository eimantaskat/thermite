use std::num::ParseIntError;

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::http::HeaderValue;
use thermite::http::header::{ALLOW, CONTENT_TYPE};
use thermite::{
    App, Error, HttpError, IntoResponse, Json, Model, Next, Query, Request, RequestInfo,
    RequestValidationError, Response, StatusCode,
};

use crate::support::{RunningServer, TestResult};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: String,
}

async fn find_item(Query(lookup): Query<Lookup>) -> Result<String, Error> {
    let id: i64 = lookup.id.parse()?;
    if id == 0 {
        return Err(HttpError::new(StatusCode::NOT_FOUND, "Item not found")
            .with_header("x-error".parse()?, HeaderValue::from_static("missing"))
            .into());
    }
    Ok(format!("item {id}"))
}

async fn json_of(response: reqwest::Response) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&response.text().await?)?)
}

#[tokio::test]
async fn an_http_error_answers_its_status_detail_and_headers() -> TestResult {
    let server = RunningServer::start(App::new().get("/items", find_item)?).await?;

    let response = reqwest::get(server.url("/items?id=0")).await?;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()["x-error"], "missing");
    assert_eq!(
        json_of(response).await?,
        json!({"detail": "Item not found"})
    );
    server.stop().await
}

#[tokio::test]
async fn a_handler_can_return_an_http_error_directly() -> TestResult {
    let app = App::new().get("/admin", || async {
        Err::<(), _>(HttpError::new(StatusCode::FORBIDDEN, "Not allowed"))
    })?;
    let server = RunningServer::start(app).await?;

    let response = reqwest::get(server.url("/admin")).await?;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_of(response).await?, json!({"detail": "Not allowed"}));
    server.stop().await
}

#[tokio::test]
async fn an_unhandled_error_answers_500_in_plain_text() -> TestResult {
    let server = RunningServer::start(App::new().get("/items", find_item)?).await?;

    let response = reqwest::get(server.url("/items?id=abc")).await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(response.text().await?, "Internal Server Error");
    server.stop().await
}

#[tokio::test]
async fn a_handler_for_an_error_type_replaces_its_response() -> TestResult {
    let app = App::new()
        .exception_handler(|_: &RequestInfo, error: &ParseIntError| {
            (StatusCode::BAD_REQUEST, format!("not a number: {error}"))
        })
        .get("/items", find_item)?;
    let server = RunningServer::start(app).await?;

    let response = reqwest::get(server.url("/items?id=abc")).await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.text().await?,
        "not a number: invalid digit found in string"
    );
    server.stop().await
}

#[tokio::test]
async fn the_validation_error_handler_reshapes_every_422() -> TestResult {
    let app = App::new()
        .exception_handler(|_: &RequestInfo, error: &RequestValidationError| {
            let fields: Vec<&Value> = error.errors().iter().map(|error| &error["loc"]).collect();
            (StatusCode::BAD_REQUEST, Json(json!({ "invalid": fields })))
        })
        .get("/items", find_item)?;
    let server = RunningServer::start(app).await?;

    let response = reqwest::get(server.url("/items")).await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_of(response).await?,
        json!({"invalid": [["query", "id"]]})
    );
    server.stop().await
}

#[tokio::test]
async fn the_last_http_error_handler_sees_routing_errors_and_middleware_sees_its_answer()
-> TestResult {
    let app = App::new()
        .middleware(|request: Request, next: Next| async move {
            let mut response: Response = next.run(request).await;
            let status = HeaderValue::from(response.status().as_u16());
            response.headers_mut().insert("x-seen-status", status);
            response
        })
        .exception_handler(|_: &RequestInfo, _: &HttpError| StatusCode::IM_A_TEAPOT)
        .exception_handler(|_: &RequestInfo, error: &HttpError| {
            let detail = error.detail().as_str().unwrap_or_default().to_owned();
            let mut response = (StatusCode::GONE, detail).into_response();
            if let Some(allow) = error.headers().get(ALLOW) {
                response.headers_mut().insert(ALLOW, allow.clone());
            }
            response
        })
        .get("/items", || async { "items" })?;
    let server = RunningServer::start(app).await?;
    let client = reqwest::Client::new();

    let missing = client.get(server.url("/users")).send().await?;
    let wrong_method = client.delete(server.url("/items")).send().await?;

    assert_eq!(missing.status(), StatusCode::GONE);
    assert_eq!(missing.headers()["x-seen-status"], "410");
    assert_eq!(wrong_method.status(), StatusCode::GONE);
    assert_eq!(wrong_method.headers()[ALLOW], "GET, HEAD");
    assert_eq!(wrong_method.text().await?, "Method Not Allowed");
    server.stop().await
}

#[test]
fn an_error_shows_the_error_it_wraps() {
    let error = Error::from(HttpError::new(StatusCode::NOT_FOUND, "Item not found"));

    assert_eq!(error.to_string(), "404 Not Found: Item not found");
    assert!(format!("{error:?}").starts_with("HttpError { status: 404,"));
}

// stands for what an async handler waits on, such as a database
async fn record(detail: &Value) -> String {
    tokio::task::yield_now().await;
    detail.as_str().unwrap_or_default().to_owned()
}

async fn recorded(request: &RequestInfo, error: &HttpError) -> (StatusCode, String) {
    let recorded = record(error.detail()).await;
    (
        error.status(),
        format!("{} {recorded}", request.uri().path()),
    )
}

#[tokio::test]
async fn an_async_exception_handler_answers_after_awaiting() -> TestResult {
    let by_function = App::new()
        .get("/items", find_item)?
        .exception_handler(recorded);
    let by_closure = App::new().get("/items", find_item)?.exception_handler(
        async |_: &RequestInfo, error: &ParseIntError| {
            tokio::task::yield_now().await;
            (StatusCode::BAD_REQUEST, format!("not a number: {error}"))
        },
    );
    let by_future = App::new().get("/items", find_item)?.exception_handler(
        |_: &RequestInfo, error: &HttpError| {
            let status = error.status();
            async move { status }
        },
    );
    let function = thermite::TestClient::start(by_function).await?;
    let closure = thermite::TestClient::start(by_closure).await?;
    let future = thermite::TestClient::start(by_future).await?;

    let missing = function.get("/items?id=0").send().await?;
    let invalid = closure.get("/items?id=x").send().await?;
    let bare = future.get("/items?id=0").send().await?;
    function.stop().await;
    closure.stop().await;
    future.stop().await;

    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.text()?, "/items Item not found");
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.text()?,
        "not a number: invalid digit found in string"
    );
    assert_eq!(bare.status(), StatusCode::NOT_FOUND);
    assert_eq!(bare.text()?, "");
    Ok(())
}

#[tokio::test]
async fn the_latest_handler_wins_whether_plain_or_async() -> TestResult {
    let app = App::new()
        .get("/items", find_item)?
        .exception_handler(recorded)
        .exception_handler(|_: &RequestInfo, _: &HttpError| "plain");
    let client = thermite::TestClient::start(app).await?;

    let missing = client.get("/items?id=0").send().await?;
    client.stop().await;

    assert_eq!(missing.text()?, "plain");
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn an_async_validation_error_handler_replaces_the_422_in_the_docs() -> TestResult {
    let app = crate::support::with_docs(App::new().get("/items", find_item)?.exception_handler(
        async |_: &RequestInfo, error: &RequestValidationError| -> (StatusCode, Json<Value>) {
            (
                StatusCode::BAD_REQUEST,
                Json(Value::from(error.errors().len())),
            )
        },
    ));
    let client = thermite::TestClient::start(app).await?;

    let invalid = client.get("/items").send().await?;
    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(invalid.text()?, "1");
    let responses = &document["paths"]["/items"]["get"]["responses"];
    assert!(responses.get("422").is_none(), "{responses}");
    Ok(())
}
