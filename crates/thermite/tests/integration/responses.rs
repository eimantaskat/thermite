use std::future::{Future, ready};

use serde::ser::Error as _;
use serde::{Serialize, Serializer};
#[cfg(feature = "openapi")]
use serde_json::Value;
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Arguments, FromRequest, Handler, IntoResponse, Json, Model, Request, Response, RouteError,
    Schema, StatusCode, TestClient, ToSchema,
};

use crate::support::{RunningServer, TestResult, with_docs};

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Created {
    id: i64,
}

struct Unserializable;

impl ToSchema for Unserializable {
    fn schema() -> Schema {
        Schema::any()
    }
}

impl Serialize for Unserializable {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(S::Error::custom("not today"))
    }
}

fn find(id: i64) -> Result<String, StatusCode> {
    if id == 1 {
        Ok("found".to_owned())
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

#[tokio::test]
async fn turns_handler_return_values_into_responses() -> TestResult {
    let app = App::new()
        .get("/text", || async { "hot iron" })?
        .delete("/empty", || async { StatusCode::NO_CONTENT })?
        .post("/created", || async {
            (StatusCode::CREATED, Json(Created { id: 7 }))
        })?
        .get("/found", || async { find(1) })?
        .get("/missing", || async { find(2) })?;
    let server = RunningServer::start(app).await?;
    let client = reqwest::Client::new();

    let text = client.get(server.url("/text")).send().await?;
    let empty = client.delete(server.url("/empty")).send().await?;
    let created = client.post(server.url("/created")).send().await?;
    let found = client.get(server.url("/found")).send().await?;
    let missing = client.get(server.url("/missing")).send().await?;

    assert_eq!(text.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    assert_eq!(text.text().await?, "hot iron");
    assert_eq!(empty.status(), StatusCode::NO_CONTENT);
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(created.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(created.text().await?, r#"{"id":7}"#);
    assert_eq!(found.text().await?, "found");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    server.stop().await
}

#[tokio::test]
async fn answers_500_when_a_json_response_does_not_serialize() -> TestResult {
    let app = App::new()
        .get("/broken", || async { Json(Unserializable) })?
        .post("/broken", || async {
            (StatusCode::CREATED, Json(Unserializable))
        })?;
    let server = RunningServer::start(app).await?;

    let plain = reqwest::get(server.url("/broken")).await?;
    let created = reqwest::Client::new()
        .post(server.url("/broken"))
        .send()
        .await?;

    for response in [plain, created] {
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.text().await?, "Internal Server Error");
    }
    server.stop().await
}

#[tokio::test]
async fn a_route_status_answers_returned_data_with_it() -> TestResult {
    let app = App::new()
        .post(
            "/items",
            (|| async { Json(Created { id: 7 }) }).status(StatusCode::CREATED),
        )?
        .post("/text", (|| async { "made" }).status(StatusCode::CREATED))?
        .delete("/items", (|| async {}).status(StatusCode::NO_CONTENT))?;
    let client = TestClient::start(app).await?;

    let json = client.post("/items").send().await?;
    let text = client.post("/text").send().await?;
    let empty = client.delete("/items").send().await?;

    assert_eq!(json.status(), StatusCode::CREATED);
    assert_eq!(json.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(json.text()?, r#"{"id":7}"#);
    assert_eq!(text.status(), StatusCode::CREATED);
    assert_eq!(text.text()?, "made");
    assert_eq!(empty.status(), StatusCode::NO_CONTENT);
    client.stop().await;
    Ok(())
}

#[test]
fn refuses_a_status_without_a_body_on_a_route_returning_text() {
    let text = App::new().delete(
        "/text",
        (|| async { "gone" }).status(StatusCode::NO_CONTENT),
    );
    let json = App::new().delete(
        "/json",
        (|| async { Json(Created { id: 7 }) }).status(StatusCode::NO_CONTENT),
    );

    assert!(matches!(
        text.err(),
        Some(RouteError::BodyForBodilessStatus { .. })
    ));
    assert!(matches!(
        json.err(),
        Some(RouteError::BodyForBodilessStatus { .. })
    ));
}

#[tokio::test]
async fn a_failure_keeps_its_own_status_in_the_docs_as_when_sent() -> TestResult {
    let app = App::new()
        .delete(
            "/items",
            (|| async { Ok::<(), String>(()) }).status(StatusCode::NO_CONTENT),
        )?
        .post(
            "/items",
            (|| async { Err::<Json<Created>, _>("failed".to_owned()) }).status(StatusCode::CREATED),
        )?
        .put(
            "/items",
            (|_: Refused| async {}).status(StatusCode::CREATED),
        )?;
    let client = TestClient::start(with_docs(app)).await?;

    let failed = client.post("/items").send().await?;

    assert_eq!(failed.status(), StatusCode::OK);
    #[cfg(feature = "openapi")]
    {
        let document: Value = client.get("/openapi.json").send().await?.json()?;
        let responses = |method: &str| -> Vec<String> {
            document["paths"]["/items"][method]["responses"]
                .as_object()
                .map(|responses| responses.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(responses("delete"), ["204"]);
        assert_eq!(responses("post"), ["201"]);
        assert_eq!(responses("put"), ["201"]);
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_status_leaves_a_status_the_handler_chose_itself() -> TestResult {
    let app = App::new()
        .post(
            "/accepted",
            (|| async { (StatusCode::ACCEPTED, Json(Created { id: 7 })) })
                .status(StatusCode::CREATED),
        )?
        .post(
            "/built",
            (|| async { Response::new("by hand".into()) }).status(StatusCode::CREATED),
        )?
        .post(
            "/missing",
            (|| async { find(2) }).status(StatusCode::CREATED),
        )?
        .post("/found", (|| async { find(1) }).status(StatusCode::CREATED))?
        .post(
            "/broken",
            (|| async { Json(Unserializable) }).status(StatusCode::CREATED),
        )?;
    let client = TestClient::start(app).await?;

    let accepted = client.post("/accepted").send().await?;
    let built = client.post("/built").send().await?;
    let missing = client.post("/missing").send().await?;
    let found = client.post("/found").send().await?;
    let broken = client.post("/broken").send().await?;

    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    assert_eq!(built.status(), StatusCode::OK);
    assert_eq!(built.text()?, "by hand");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(found.status(), StatusCode::CREATED);
    assert_eq!(broken.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    Ok(())
}

struct Refused;

impl FromRequest for Refused {
    type Rejection = &'static str;

    fn from_request(
        _: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, &'static str>> + Send {
        ready(Err("refused"))
    }
}

#[tokio::test]
async fn a_route_status_leaves_responses_built_from_data_and_failures() -> TestResult {
    let app = App::new()
        .post(
            "/moved",
            (|| async {
                let mut response = Json(Created { id: 7 }).into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                response
            })
            .status(StatusCode::CREATED),
        )?
        .post(
            "/built",
            (|| async { Json(Created { id: 7 }).into_response() }).status(StatusCode::CREATED),
        )?
        .post(
            "/failed",
            (|| async { Err::<Json<Created>, _>("failed") }).status(StatusCode::CREATED),
        )?
        .post(
            "/refused",
            (|_: Refused| async {}).status(StatusCode::CREATED),
        )?;
    let client = TestClient::start(app).await?;

    let moved = client.post("/moved").send().await?;
    let built = client.post("/built").send().await?;
    let failed = client.post("/failed").send().await?;
    let refused = client.post("/refused").send().await?;

    assert_eq!(moved.status(), StatusCode::NOT_FOUND);
    assert_eq!(built.status(), StatusCode::OK);
    assert_eq!(failed.status(), StatusCode::OK);
    assert_eq!(refused.status(), StatusCode::OK);
    assert_eq!(refused.text()?, "refused");
    client.stop().await;
    Ok(())
}
