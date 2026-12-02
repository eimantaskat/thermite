use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(feature = "multipart")]
use thermite::TestMultipart;
use thermite::http::header::{AUTHORIZATION, COOKIE, HOST};
use thermite::{
    App, Cookie, Form, Header, HttpBasicCredentials, Json, Model, Query, SecurityScheme,
    StatusCode, TestClient,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    limit: i64,
    #[model(default = Vec::<String>::new())]
    tag: Vec<String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Client {
    x_token: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session_id: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    price: f64,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Loose {
    name: String,
}

#[derive(SecurityScheme)]
#[security(api_key, query = "api_key")]
struct QueryKey(String);

#[derive(SecurityScheme)]
#[security(api_key, header = "x-key")]
struct HeaderKey(String);

#[derive(SecurityScheme)]
#[security(api_key, cookie = "session")]
struct CookieKey(String);

#[derive(SecurityScheme)]
#[security(http_basic)]
struct Admin(HttpBasicCredentials);

async fn client() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new()
        .get("/search", |Query(search): Query<Search>| async move {
            format!("{} {:?}", search.limit, search.tag)
        })?
        .get("/client", |Header(client): Header<Client>| async move {
            client.x_token
        })?
        .get("/session", |Cookie(session): Cookie<Session>| async move {
            session.session_id
        })?
        .post("/login", |Form(login): Form<Login>| async move {
            login.username
        })?
        .post("/items", |Json(item): Json<Item>| async move {
            format!("{} {}", item.name, item.price)
        })?
        .post(
            "/counts",
            |Json(counts): Json<HashMap<String, i64>>| async move { counts.len().to_string() },
        )?
        .post(
            "/loose",
            |Json(loose): Json<Loose>| async move { loose.name },
        )?
        .get("/query-key", |QueryKey(key): QueryKey| async move { key })?
        .get("/maybe-query-key", |key: Option<QueryKey>| async move {
            key.map_or_else(|| "anonymous".to_owned(), |QueryKey(key)| key)
        })?
        .get(
            "/header-key",
            |HeaderKey(key): HeaderKey| async move { key },
        )?
        .get(
            "/cookie-key",
            |CookieKey(key): CookieKey| async move { key },
        )?
        .get("/admin", |Admin(credentials): Admin| async move {
            credentials.username
        })?;
    Ok(TestClient::start(app).await?)
}

fn repeated(location: &[&str], values: &Value) -> Value {
    json!({"detail": [{
        "type": "multiple_values",
        "loc": location,
        "msg": "Input should be a single value",
        "input": values,
    }]})
}

fn duplicate_key(position: usize, key: &str) -> Value {
    json!({"detail": [{
        "type": "json_invalid",
        "loc": ["body", position],
        "msg": "JSON decode error",
        "input": {},
        "ctx": {"error": format!("duplicate key `{key}`")},
    }]})
}

#[tokio::test]
async fn a_single_query_parameter_sent_twice_answers_422_while_a_list_takes_both() -> TestResult {
    let client = client().await?;

    let list = client.get("/search?limit=1&tag=a&tag=b").send().await?;
    let refused = client.get("/search?limit=1&tag=a&limit=1").send().await?;

    assert_eq!(list.text()?, r#"1 ["a", "b"]"#);
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.json::<Value>()?,
        repeated(&["query", "limit"], &json!(["1", "1"]))
    );
    Ok(())
}

#[tokio::test]
async fn a_single_header_or_cookie_sent_twice_answers_422() -> TestResult {
    let client = client().await?;

    let header = client
        .get("/client")
        .header("x-token", "a")
        .header("x-token", "b")
        .send()
        .await?;
    let cookie = client
        .get("/session")
        .header(COOKIE, "session_id=a; session_id=b")
        .send()
        .await?;

    assert_eq!(header.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        header.json::<Value>()?,
        repeated(&["header", "x-token"], &json!(["a", "b"]))
    );
    assert_eq!(
        cookie.json::<Value>()?,
        repeated(&["cookie", "session_id"], &json!(["a", "b"]))
    );
    Ok(())
}

#[tokio::test]
async fn a_form_field_sent_twice_answers_422() -> TestResult {
    let client = client().await?;

    let refused = client
        .post("/login")
        .form([("username", "ada"), ("username", "")])
        .send()
        .await?;

    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.json::<Value>()?,
        repeated(&["body", "username"], &json!(["ada", ""]))
    );
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test]
async fn a_multipart_field_sent_twice_answers_422() -> TestResult {
    let client = client().await?;
    let form = TestMultipart::new()
        .text("username", "ada")
        .text("username", "grace");

    let refused = client.post("/login").multipart(&form).send().await?;

    assert_eq!(
        refused.json::<Value>()?,
        repeated(&["body", "username"], &json!(["ada", "grace"]))
    );
    Ok(())
}

#[tokio::test]
async fn a_second_cookie_authorization_or_host_header_answers_400_wherever_it_is_sent() -> TestResult
{
    let client = client().await?;

    let cookies = client
        .get("/session")
        .header(COOKIE, "session_id=a")
        .header(COOKIE, "other=b")
        .send()
        .await?;
    let authorizations = client
        .get("/admin")
        .header(AUTHORIZATION, "Basic dXNlcjpwYXNz")
        .header(AUTHORIZATION, "Basic dXNlcjpwYXNz")
        .send()
        .await?;
    let elsewhere = client
        .get("/nowhere")
        .header(COOKIE, "a=1")
        .header(COOKIE, "b=2")
        .send()
        .await?;
    let hosts = client
        .get("/session")
        .header(HOST, "testserver")
        .header(HOST, "evil.example.com")
        .send()
        .await?;

    assert_eq!(cookies.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        cookies.text()?,
        r#"{"detail":"The Cookie header must be sent only once."}"#
    );
    assert_eq!(authorizations.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        authorizations.text()?,
        r#"{"detail":"The Authorization header must be sent only once."}"#
    );
    assert_eq!(elsewhere.status(), StatusCode::BAD_REQUEST);
    assert_eq!(hosts.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        hosts.text()?,
        r#"{"detail":"The Host header must be sent only once."}"#
    );
    Ok(())
}

#[tokio::test]
async fn a_json_body_repeating_a_key_answers_422_whether_or_not_serde_would_take_it() -> TestResult
{
    let client = client().await?;
    let post = |path: &'static str, body: &'static str| {
        client
            .post(path)
            .header("content-type", "application/json")
            .body(body)
            .send()
    };

    let field = post("/items", r#"{"name": "a", "price": 1, "name": "b"}"#).await?;
    let map = post("/counts", r#"{"a": 1, "b": 2, "a": 3}"#).await?;
    let ignored = post("/loose", r#"{"name": "a", "x": 1, "x": 2}"#).await?;
    let distinct = post("/counts", r#"{"a": 1, "b": 2}"#).await?;

    assert_eq!(field.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(field.json::<Value>()?, duplicate_key(31, "name"));
    assert_eq!(map.json::<Value>()?, duplicate_key(19, "a"));
    assert_eq!(ignored.json::<Value>()?, duplicate_key(24, "x"));
    assert_eq!(distinct.text()?, "2");
    Ok(())
}

#[tokio::test]
async fn an_api_key_sent_twice_answers_401_even_where_it_is_optional() -> TestResult {
    let client = client().await?;

    let query = client.get("/query-key?api_key=a&api_key=a").send().await?;
    let optional = client
        .get("/maybe-query-key?api_key=a&api_key=")
        .send()
        .await?;
    let header = client
        .get("/header-key")
        .header("x-key", "a")
        .header("x-key", "a")
        .send()
        .await?;
    let cookie = client
        .get("/cookie-key")
        .header(COOKIE, "session=a; theme=dark; session=a")
        .send()
        .await?;
    let anonymous = client.get("/maybe-query-key").send().await?;

    assert_eq!(query.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(optional.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(cookie.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.text()?, "anonymous");
    Ok(())
}
