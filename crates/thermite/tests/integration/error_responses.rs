use serde::Deserialize;
use thermite::{
    App, Error, HttpError, IntoResponse, Model, Path, RequestInfo, StatusCode, TestClient, get,
    routes,
};

use crate::support::TestResult;

#[derive(Debug, thiserror::Error, IntoResponse)]
enum ItemError {
    #[error("Item not found")]
    #[response(status = 404)]
    NotFound,
    #[error("{0} is taken")]
    #[response(status = 409, description = "Name taken")]
    Taken(String),
    #[error("the store is down: {reason}")]
    #[response(status = 503)]
    Down { reason: String },
}

#[derive(Debug, thiserror::Error, IntoResponse)]
#[error("not yours")]
#[response(status = 403, description = "Not the owner")]
struct NotOwner;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[get("/items/{item_id}")]
async fn read_item(Path(path): Path<ItemPath>) -> Result<&'static str, ItemError> {
    match path.item_id.as_str() {
        "foo" => Ok("The Foo Wrestlers"),
        "bar" => Err(ItemError::Taken(path.item_id)),
        "down" => Err(ItemError::Down {
            reason: "maintenance".to_owned(),
        }),
        _ => Err(ItemError::NotFound),
    }
}

#[get("/owned")]
async fn read_owned() -> Result<(), NotOwner> {
    Err(NotOwner)
}

#[get("/wrapped")]
async fn read_wrapped() -> Result<(), Error> {
    Err(ItemError::NotFound)?
}

fn app() -> Result<App, thermite::RouteError> {
    App::new().routes(routes![read_item, read_owned, read_wrapped])
}

#[tokio::test]
async fn answers_the_status_of_each_variant_with_its_message() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let mut answered = Vec::new();
    for path in [
        "/items/foo",
        "/items/baz",
        "/items/bar",
        "/items/down",
        "/owned",
    ] {
        let response = client.get(path).send().await?;
        answered.push((response.status().as_u16(), response.text()?.to_owned()));
    }
    client.stop().await;

    assert_eq!(
        answered,
        [
            (200, "The Foo Wrestlers".to_owned()),
            (404, r#"{"detail":"Item not found"}"#.to_owned()),
            (409, r#"{"detail":"bar is taken"}"#.to_owned()),
            (503, r#"{"detail":"Service Unavailable"}"#.to_owned()),
            (403, r#"{"detail":"not yours"}"#.to_owned()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn an_exception_handler_for_the_type_replaces_its_answer() -> TestResult {
    let app = app()?
        .exception_handler(|_: &RequestInfo, error: &ItemError| match error {
            ItemError::NotFound => (StatusCode::GONE, "gone".to_owned()),
            other => (StatusCode::IM_A_TEAPOT, other.to_string()),
        })
        .exception_handler(|_: &RequestInfo, _: &HttpError| "an HttpError");
    let client = TestClient::start(app).await?;

    let missing = client.get("/items/baz").send().await?;
    let taken = client.get("/items/bar").send().await?;
    let down = client.get("/items/down").send().await?;
    let wrapped = client.get("/wrapped").send().await?;
    let owned = client.get("/owned").send().await?;
    client.stop().await;

    assert_eq!(missing.status(), StatusCode::GONE);
    assert_eq!(missing.text()?, "gone");
    assert_eq!(taken.text()?, "bar is taken");
    assert_eq!(down.text()?, "the store is down: maintenance");
    assert_eq!(wrapped.status(), StatusCode::GONE);
    assert_eq!(owned.status(), StatusCode::FORBIDDEN);
    assert_eq!(owned.text()?, r#"{"detail":"not yours"}"#);
    Ok(())
}

#[tokio::test]
async fn through_thermite_error_it_answers_500() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let wrapped = client.get("/wrapped").send().await?;
    client.stop().await;

    assert_eq!(wrapped.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(wrapped.text()?, "Internal Server Error");
    Ok(())
}

#[test]
fn lists_each_status_with_a_detail_body() {
    assert_eq!(
        ItemError::describe(),
        [
            HttpError::response_description(StatusCode::NOT_FOUND, "Not Found"),
            HttpError::response_description(StatusCode::CONFLICT, "Name taken"),
            HttpError::response_description(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable"),
        ]
    );
    assert_eq!(
        NotOwner::describe(),
        [HttpError::response_description(
            StatusCode::FORBIDDEN,
            "Not the owner"
        )]
    );
}

#[derive(Debug, thiserror::Error, IntoResponse)]
enum Unusual {
    #[error("unusual")]
    #[response(status = 499)]
    Closed,
    #[error("the secret is 42")]
    #[response(status = 599)]
    Secret,
}

#[test]
fn a_status_without_a_reason_phrase_is_described_as_an_error() -> TestResult {
    assert_eq!(
        Unusual::describe(),
        [
            HttpError::response_description(StatusCode::from_u16(499)?, "Error"),
            HttpError::response_description(StatusCode::from_u16(599)?, "Error"),
        ]
    );
    assert_eq!(Unusual::Closed.into_response().status().as_u16(), 499);
    let secret = Unusual::Secret.into_response();
    assert_eq!(secret.status().as_u16(), 599);
    assert_eq!(
        secret.body().as_bytes().map(|bytes| &bytes[..]),
        Some(&br#"{"detail":"Internal Server Error"}"#[..])
    );
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn the_docs_list_the_statuses_of_the_variants() -> TestResult {
    use serde_json::{Value, json};

    let client = TestClient::start(crate::support::with_docs(app()?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    let responses = &document["paths"]["/items/{item_id}"]["get"]["responses"];
    let detail = json!({
        "type": "object",
        "properties": {"detail": {"title": "Detail", "type": "string"}},
        "required": ["detail"]
    });
    assert_eq!(responses["404"]["description"], "Not Found");
    assert_eq!(responses["409"]["description"], "Name taken");
    assert_eq!(responses["503"]["description"], "Service Unavailable");
    assert_eq!(
        responses["409"]["content"]["application/json"]["schema"],
        detail
    );
    assert!(
        document["paths"]["/wrapped"]["get"]["responses"]
            .get("404")
            .is_none()
    );
    Ok(())
}
