use serde::{Deserialize, Serialize};
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Cookie, Field, Header, Json, Model, Path, Query, ServerError, StatusCode, TestClient,
    ToSchema,
};

use crate::support::{RunningServer, TestResult};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: i64,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    #[model(default = 10)]
    limit: i64,
    #[model(default = Vec::<String>::new())]
    tags: Vec<String>,
    search: Option<String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Client {
    x_token: String,
    #[model(default = Vec::<String>::new())]
    x_tag: Vec<String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session_id: String,
}

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    price: f64,
}

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Updated {
    item_id: i64,
    limit: i64,
    tags: Vec<String>,
    search: Option<String>,
    token: String,
    client_tags: Vec<String>,
    session: String,
    item: Item,
}

async fn update_item(
    Path(path): Path<ItemPath>,
    Query(paging): Query<Paging>,
    Header(client): Header<Client>,
    Cookie(session): Cookie<Session>,
    Json(item): Json<Item>,
) -> Json<Updated> {
    Json(Updated {
        item_id: path.item_id,
        limit: paging.limit,
        tags: paging.tags,
        search: paging.search,
        token: client.x_token,
        client_tags: client.x_tag,
        session: session.session_id,
        item,
    })
}

fn update_request(
    client: &reqwest::Client,
    server: &RunningServer,
    path: &str,
) -> reqwest::RequestBuilder {
    client
        .put(server.url(path))
        .header("x-token", "secret")
        .header("cookie", "theme=dark; session_id=abc")
        .header("content-type", "application/json")
        .body(r#"{"name": "anvil", "price": 9.5}"#)
}

#[tokio::test]
async fn reads_each_location_into_its_model_and_answers_with_json() -> TestResult {
    let server = RunningServer::start(App::new().put("/items/{item_id}", update_item)?).await?;
    let client = reqwest::Client::new();

    let response = update_request(&client, &server, "/items/5?limit=3&tags=a&tags=b&search=x")
        .header("x-tag", "red")
        .header("x-tag", "blue")
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(
        response.text().await?,
        concat!(
            r#"{"item_id":5,"limit":3,"tags":["a","b"],"search":"x","token":"secret","#,
            r#""client_tags":["red","blue"],"session":"abc","item":{"name":"anvil","price":9.5}}"#
        )
    );
    server.stop().await
}

#[tokio::test]
async fn fills_missing_fields_with_their_defaults_and_none() -> TestResult {
    let server = RunningServer::start(App::new().put("/items/{item_id}", update_item)?).await?;

    let response = update_request(&reqwest::Client::new(), &server, "/items/5")
        .send()
        .await?;

    assert_eq!(
        response.text().await?,
        concat!(
            r#"{"item_id":5,"limit":10,"tags":[],"search":null,"token":"secret","#,
            r#""client_tags":[],"session":"abc","item":{"name":"anvil","price":9.5}}"#
        )
    );
    server.stop().await
}

#[tokio::test]
async fn reports_missing_headers_and_cookies_by_their_names_in_the_request() -> TestResult {
    let server = RunningServer::start(App::new().put("/items/{item_id}", update_item)?).await?;

    let response = reqwest::Client::new()
        .put(server.url("/items/5"))
        .header("content-type", "application/json")
        .body(r#"{"name": "anvil", "price": 9.5}"#)
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.text().await?,
        concat!(
            r#"{"detail":["#,
            r#"{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null},"#,
            r#"{"type":"missing","loc":["cookie","session_id"],"msg":"Field required","input":null}"#,
            r"]}"
        )
    );
    server.stop().await
}

#[tokio::test]
async fn answers_422_for_an_integer_too_large_for_an_i64() -> TestResult {
    let server = RunningServer::start(App::new().put("/items/{item_id}", update_item)?).await?;

    let response = update_request(
        &reqwest::Client::new(),
        &server,
        "/items/5?limit=18446744073709551615",
    )
    .send()
    .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.text().await?,
        concat!(
            r#"{"detail":[{"type":"int_parsing_size","loc":["query","limit"],"#,
            r#""msg":"Unable to parse input string as an integer, exceeded maximum size","#,
            r#""input":"18446744073709551615"}]}"#
        )
    );
    server.stop().await
}

#[derive(Deserialize)]
struct Mismatched {
    id: String,
}

impl Model for Mismatched {
    fn fields() -> Vec<Field> {
        vec![Field::new("id", i64::schema())]
    }
}

#[tokio::test]
async fn answers_500_when_a_model_and_its_serde_impl_disagree() -> TestResult {
    let app = App::new().get("/items", |Query(item): Query<Mismatched>| async { item.id })?;
    let server = RunningServer::start(app).await?;

    let response = reqwest::get(server.url("/items?id=5")).await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.text().await?, "Internal Server Error");
    server.stop().await
}

// serde reads it as a map rather than a struct, so the extractor names its fields from the model
#[derive(Deserialize)]
#[serde(transparent)]
struct Labels(std::collections::BTreeMap<String, Option<String>>);

impl Model for Labels {
    fn fields() -> Vec<Field> {
        vec![
            Field::new("colour", String::schema()),
            Field::new("size", String::schema()).optional(),
        ]
    }
}

#[tokio::test]
async fn a_model_serde_reads_as_a_map_takes_the_fields_the_model_declares() -> TestResult {
    let app = App::new().get("/labels", |Query(labels): Query<Labels>| async move {
        format!("{:?}", labels.0)
    })?;
    let server = RunningServer::start(app).await?;

    let both = reqwest::get(server.url("/labels?colour=red&size=xl&other=1")).await?;
    let one = reqwest::get(server.url("/labels?colour=red")).await?;

    assert_eq!(
        both.text().await?,
        r#"{"colour": Some("red"), "size": Some("xl")}"#
    );
    assert_eq!(
        one.text().await?,
        r#"{"colour": Some("red"), "size": None}"#
    );
    server.stop().await
}

#[derive(Deserialize)]
struct Unread {
    id: i64,
}

impl Model for Unread {
    fn fields() -> Vec<Field> {
        vec![
            Field::new("id", i64::schema()),
            Field::new("extra", String::schema()),
        ]
    }
}

#[tokio::test]
async fn refuses_to_start_with_a_model_declaring_a_field_its_deserialize_does_not_read()
-> TestResult {
    let app = App::new().get("/items", |Query(item): Query<Unread>| async move {
        item.id.to_string()
    })?;

    let Some(ServerError::Startup(error)) = TestClient::start(app).await.err() else {
        return Err("the app started".into());
    };

    assert_eq!(
        error.to_string(),
        format!(
            "GET /items reads {} from the query parameters, which declares the field extra that its Deserialize doesn't read",
            std::any::type_name::<Unread>()
        )
    );
    Ok(())
}

#[test]
fn rejects_a_route_with_two_bodies() {
    let error = App::new()
        .post("/items", |_: Json<Item>, _: Json<Item>| async {})
        .map(|_| ())
        .map_err(|error| error.to_string());

    assert_eq!(
        error,
        Err("`/items` declares more than one body".to_owned())
    );
}
