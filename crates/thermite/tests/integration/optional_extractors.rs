// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::convert::Infallible;

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Cookie, Dependency, Depends, Extension, Form, Header, Json, Model, Next, Query, Request,
    StatusCode, TestClient,
};

use crate::support::{DOCS_STATUS, TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
}

async fn create_item(item: Option<Json<Item>>) -> String {
    match item {
        Some(Json(item)) => item.name,
        None => "no item".to_owned(),
    }
}

async fn items() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new().post("/items", create_item)?;
    Ok(TestClient::start(with_docs(app)).await?)
}

#[tokio::test]
async fn an_optional_body_is_none_when_the_request_sends_none() -> TestResult {
    let client = items().await?;

    let without = client.post("/items").send().await?;
    let empty_json = client
        .post("/items")
        .header(CONTENT_TYPE, "application/json")
        .send()
        .await?;
    let sent = client
        .post("/items")
        .json(&json!({"name": "hammer"}))
        .send()
        .await?;

    assert_eq!(without.text()?, "no item");
    assert_eq!(empty_json.text()?, "no item");
    assert_eq!(sent.text()?, "hammer");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_optional_body_that_is_sent_is_refused_as_a_required_one_is() -> TestResult {
    let client = items().await?;
    let send = |content_type: &'static str, body: &'static str| {
        client
            .post("/items")
            .header(CONTENT_TYPE, content_type)
            .body(body)
            .send()
    };

    let null = send("application/json", "null").await?;
    let invalid = send("application/json", r#"{"name": 1}"#).await?;
    let broken = send("application/json", "{").await?;
    let not_json = send("text/plain", "hammer").await?;

    assert_eq!(null.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        null.json::<Value>()?["detail"][0]["type"],
        "model_attributes_type"
    );
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.json::<Value>()?["detail"][0]["type"], "string_type");
    assert_eq!(broken.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(broken.json::<Value>()?["detail"][0]["type"], "json_invalid");
    assert_eq!(not_json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn documents_an_optional_body_as_not_required() -> TestResult {
    let client = items().await?;

    let response = client.get("/openapi.json").send().await?;

    assert_eq!(response.status(), DOCS_STATUS);
    if response.status() == StatusCode::OK {
        let document: Value = response.json()?;
        let body = &document["paths"]["/items"]["post"]["requestBody"];
        assert_eq!(
            *body,
            json!({
                "content": {
                    "application/json": { "schema": { "$ref": "#/components/schemas/Item" } }
                }
            })
        );
    }
    client.stop().await;
    Ok(())
}

#[derive(Clone)]
struct Draft;

impl Dependency for Draft {
    type Needs = Option<Json<Item>>;
    type Rejection = Infallible;

    async fn resolve(_: Option<Json<Item>>) -> Result<Self, Infallible> {
        Ok(Self)
    }
}

#[test]
fn refuses_a_route_reading_its_body_as_both_required_and_optional() {
    let added = App::new().post("/items", |_: Depends<Draft>, _: Json<Item>| async {});

    assert_eq!(
        added.map(|_| ()).map_err(|error| error.to_string()),
        Err("`/items` reads its body as both required and optional".to_owned())
    );
}

#[derive(Clone)]
struct User(String);

async fn read_me(user: Option<Extension<User>>) -> String {
    user.map_or_else(|| "anonymous".to_owned(), |Extension(User(name))| name)
}

#[tokio::test]
async fn an_optional_extension_is_none_when_no_middleware_put_it_there() -> TestResult {
    let app = App::new()
        .middleware(|mut request: Request, next: Next| async move {
            if request.uri().query() == Some("as=alice") {
                request.extensions_mut().insert(User("alice".to_owned()));
            }
            next.run(request).await
        })
        .get("/me", read_me)?;
    let client = TestClient::start(app).await?;

    let alice = client.get("/me?as=alice").send().await?;
    let nobody = client.get("/me").send().await?;

    assert_eq!(alice.text()?, "alice");
    assert_eq!(nobody.text()?, "anonymous");
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    #[model(ge = 1, default = 5)]
    limit: Option<i64>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Filter {
    name: String,
    #[model(default = 5)]
    limit: Option<i64>,
}

async fn search(Json(filter): Json<Filter>) -> String {
    format!("{} {:?}", filter.name, filter.limit)
}

async fn list(Query(paging): Query<Paging>) -> String {
    format!("{:?}", paging.limit)
}

#[tokio::test]
async fn a_nullable_field_with_a_default_takes_it_only_when_missing() -> TestResult {
    let app = App::new().post("/search", search)?.get("/items", list)?;
    let client = TestClient::start(with_docs(app)).await?;
    let search = |body: Value| client.post("/search").json(&body).send();

    let missing = search(json!({"name": "a"})).await?;
    let null = search(json!({"name": "a", "limit": null})).await?;
    let given = search(json!({"name": "a", "limit": 7})).await?;
    let invalid = search(json!({"name": "a", "limit": "7"})).await?;
    let query_missing = client.get("/items").send().await?;
    let query_given = client.get("/items?limit=7").send().await?;
    let query_null = client.get("/items?limit=null").send().await?;
    let query_too_small = client.get("/items?limit=0").send().await?;

    assert_eq!(missing.text()?, "a Some(5)");
    assert_eq!(null.text()?, "a None");
    assert_eq!(given.text()?, "a Some(7)");
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.json::<Value>()?["detail"][0]["type"], "int_type");
    assert_eq!(query_missing.text()?, "Some(5)");
    assert_eq!(query_given.text()?, "Some(7)");
    assert_eq!(query_null.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(query_too_small.status(), StatusCode::UNPROCESSABLE_ENTITY);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn documents_a_nullable_field_with_a_default_like_pydantic() -> TestResult {
    let app = App::new().post("/search", search)?.get("/items", list)?;
    let client = TestClient::start(with_docs(app)).await?;

    let response = client.get("/openapi.json").send().await?;

    assert_eq!(response.status(), DOCS_STATUS);
    if response.status() == StatusCode::OK {
        let document: Value = response.json()?;
        assert_eq!(
            document["components"]["schemas"]["Filter"]["properties"]["limit"],
            json!({
                "anyOf": [{"type": "integer"}, {"type": "null"}],
                "default": 5,
                "title": "Limit"
            })
        );
        assert_eq!(
            document["paths"]["/items"]["get"]["parameters"][0],
            json!({
                "in": "query",
                "name": "limit",
                "required": false,
                "schema": {
                    "anyOf": [{"minimum": 1, "type": "integer"}, {"type": "null"}],
                    "default": 5,
                    "title": "Limit"
                }
            })
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_whitespace_only_optional_body_is_sent_and_is_not_json() -> TestResult {
    let client = items().await?;

    let response = client
        .post("/items")
        .header(CONTENT_TYPE, "application/json")
        .body(" \n")
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<Value>()?["detail"][0]["type"],
        "json_invalid"
    );
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Order {
    paging: Paging,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Limits {
    #[model(default = 5)]
    x_limit: Option<i64>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Preferences {
    #[model(default = 5)]
    page_size: Option<i64>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Signup {
    name: String,
    #[model(default = 5)]
    age: Option<i64>,
}

#[tokio::test]
async fn a_missing_nullable_field_takes_its_default_in_every_kind_of_model() -> TestResult {
    let app = App::new()
        .post("/orders", |Json(order): Json<Order>| async move {
            format!("{:?}", order.paging.limit)
        })?
        .get("/headers", |Header(limits): Header<Limits>| async move {
            format!("{:?}", limits.x_limit)
        })?
        .get(
            "/cookies",
            |Cookie(preferences): Cookie<Preferences>| async move {
                format!("{:?}", preferences.page_size)
            },
        )?
        .post("/signup", |Form(signup): Form<Signup>| async move {
            format!("{} {:?}", signup.name, signup.age)
        })?;
    let client = TestClient::start(app).await?;

    let nested = client
        .post("/orders")
        .json(&json!({"paging": {}}))
        .send()
        .await?;
    let nested_null = client
        .post("/orders")
        .json(&json!({"paging": {"limit": null}}))
        .send()
        .await?;
    let header = client.get("/headers").send().await?;
    let cookie = client.get("/cookies").send().await?;
    let form = client
        .post("/signup")
        .form([("name", "ada")])
        .send()
        .await?;

    assert_eq!(nested.text()?, "Some(5)");
    assert_eq!(nested_null.text()?, "None");
    assert_eq!(header.text()?, "Some(5)");
    assert_eq!(cookie.text()?, "Some(5)");
    assert_eq!(form.text()?, "ada Some(5)");
    client.stop().await;
    Ok(())
}
