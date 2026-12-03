// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::convert::Infallible;
use std::error::Error;

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{
    App, Dependency, Depends, Form, InputLimits, Json, Model, Query, SecurityScheme, StatusCode,
    TestClient,
};
#[cfg(feature = "multipart")]
use thermite::{TestMultipart, UploadFile};
#[cfg(feature = "websocket")]
use thermite::{TestWebSocketError, WebSocket, WebSocketDisconnect};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    #[model(default)]
    tag: Vec<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Fields {
    #[model(default)]
    name: Vec<String>,
}

#[cfg(feature = "multipart")]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Files {
    #[model(default)]
    name: Vec<String>,
    #[model(default)]
    file: Vec<UploadFile>,
}

#[derive(SecurityScheme)]
#[security(api_key, query = "api_key")]
struct QueryKey(String);

#[derive(Clone)]
struct Tags(usize);

impl Dependency for Tags {
    type Needs = Query<Search>;
    type Rejection = Infallible;

    async fn resolve(Query(search): Query<Search>) -> Result<Self, Infallible> {
        Ok(Self(search.tag.len()))
    }
}

fn app(limits: InputLimits) -> Result<App, Box<dyn Error>> {
    let app = App::new()
        .input_limits(limits)
        .get("/search", |Query(search): Query<Search>| async move {
            Json(json!(search.tag.len()))
        })?
        .get("/plain", || async { "plain" })?
        .post("/fields", |Form(fields): Form<Fields>| async move {
            Json(json!(fields.name.len()))
        })?;
    #[cfg(feature = "multipart")]
    let app = app.post("/files", |Form(files): Form<Files>| async move {
        Json(json!([files.name.len(), files.file.len()]))
    })?;
    Ok(app)
}

fn query(count: usize) -> String {
    vec!["tag=a"; count].join("&")
}

#[cfg(feature = "multipart")]
fn texts(count: usize) -> TestMultipart {
    (0..count).fold(TestMultipart::new(), |form, _| form.text("name", "n"))
}

#[cfg(feature = "multipart")]
fn files(count: usize) -> TestMultipart {
    (0..count).fold(TestMultipart::new(), |form, _| {
        form.file("file", "a.txt", "text/plain", "")
    })
}

#[tokio::test]
async fn reads_1000_query_parameters_by_default_and_refuses_1001_with_400() -> TestResult {
    let client = TestClient::start(app(InputLimits::default())?).await?;

    let at_limit = client
        .get(format!("/search?{}", query(1000)))
        .send()
        .await?;
    let past_limit = client
        .get(format!("/search?{}", query(1001)))
        .send()
        .await?;

    assert_eq!(at_limit.status(), StatusCode::OK);
    assert_eq!(at_limit.json::<Value>()?, json!(1000));
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Too many query parameters. Maximum number of query parameters is 1000."})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_query_parameter_limit_is_the_app_setting() -> TestResult {
    let limits = InputLimits::default().with_query_parameter_limit(2);
    let client = TestClient::start(app(limits)?).await?;

    let at_limit = client.get("/search?tag=a&&tag=b&").send().await?;
    let past_limit = client.get("/search?tag=a&tag=b&other").send().await?;
    let unread = client.get(format!("/plain?{}", query(3))).send().await?;

    assert_eq!(at_limit.status(), StatusCode::OK);
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(unread.status(), StatusCode::OK);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_query_past_its_limit_is_refused_before_the_body_is_read() -> TestResult {
    let limits = InputLimits::default().with_query_parameter_limit(0);
    let app = App::new()
        .input_limits(limits)
        .post("/items", |_: Query<Search>, _: Json<i64>| async { "" })?;
    let client = TestClient::start(app).await?;

    let response = client.post("/items?tag=a").body("not json").send().await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_urlencoded_form_is_held_to_the_form_field_limit() -> TestResult {
    let default = TestClient::start(app(InputLimits::default())?).await?;
    let limited = TestClient::start(app(InputLimits::default().with_form_field_limit(2))?).await?;
    let names = |count: usize| vec![("name", "n"); count];

    let at_default = default.post("/fields").form(names(1000)).send().await?;
    let past_default = default.post("/fields").form(names(1001)).send().await?;
    let at_limit = limited.post("/fields").form(names(2)).send().await?;
    let past_limit = limited.post("/fields").form(names(3)).send().await?;

    assert_eq!(at_default.json::<Value>()?, json!(1000));
    assert_eq!(past_default.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        past_default.json::<Value>()?,
        json!({"detail": "Too many fields. Maximum number of fields is 1000."})
    );
    assert_eq!(at_limit.json::<Value>()?, json!(2));
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Too many fields. Maximum number of fields is 2."})
    );
    default.stop().await;
    limited.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_urlencoded_value_is_held_to_the_field_size_limit_once_decoded() -> TestResult {
    let client = TestClient::start(app(InputLimits::default().with_field_size_limit(4))?).await?;

    let at_limit = client.post("/fields").form([("name", "žė")]).send().await?;
    let past_limit = client
        .post("/fields")
        .form([("name", "abcde")])
        .send()
        .await?;
    let default = TestClient::start(app(InputLimits::default())?)
        .await?
        .with_body_limit(4 * 1024 * 1024);
    let largest = "a".repeat(1024 * 1024);
    let larger = "a".repeat(1024 * 1024 + 1);
    let at_default = default
        .post("/fields")
        .form([("name", &largest)])
        .send()
        .await?;
    let past_default = default
        .post("/fields")
        .form([("name", &larger)])
        .send()
        .await?;

    assert_eq!(at_limit.json::<Value>()?, json!(1));
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Part exceeded maximum size of 4 bytes."})
    );
    assert_eq!(at_default.json::<Value>()?, json!(1));
    assert_eq!(past_default.status(), StatusCode::PAYLOAD_TOO_LARGE);
    client.stop().await;
    default.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_query_parameter_of_a_dependency_is_held_to_the_limit() -> TestResult {
    let app = App::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(2))
        .get("/tags", |Depends(Tags(count)): Depends<Tags>| async move {
            Json(json!(count))
        })?;
    let client = TestClient::start(app).await?;

    let at_limit = client.get("/tags?tag=a&tag=b").send().await?;
    let past_limit = client.get("/tags?tag=a&tag=b&tag=c").send().await?;

    assert_eq!(at_limit.json::<Value>()?, json!(2));
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_api_key_in_the_query_is_found_past_the_limit_on_a_route_without_query_parameters()
-> TestResult {
    let app = App::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(0))
        .get("/key", |QueryKey(key): QueryKey| async move { key })?
        .get(
            "/search",
            |QueryKey(key): QueryKey, Query(search): Query<Search>| async move {
                format!("{key} {}", search.tag.len())
            },
        )?;
    let client = TestClient::start(app).await?;

    let key_only = client
        .get(format!("/key?{}&api_key=secret", query(1500)))
        .send()
        .await?;
    let with_parameters = client.get("/search?api_key=secret").send().await?;

    assert_eq!(key_only.status(), StatusCode::OK);
    assert_eq!(key_only.text()?, "secret");
    assert_eq!(with_parameters.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test]
async fn a_multipart_form_is_held_to_the_field_and_file_limits() -> TestResult {
    let limits = InputLimits::default()
        .with_form_field_limit(2)
        .with_file_limit(3);
    let client = TestClient::start(app(limits)?).await?;
    let send = |form: TestMultipart| {
        let client = &client;
        async move { client.post("/files").multipart(&form).send().await }
    };

    let at_limits = send(texts(2).file("file", "a.txt", "text/plain", "")).await?;
    let more_fields = send(texts(3)).await?;
    let more_files = send(files(4)).await?;

    assert_eq!(at_limits.json::<Value>()?, json!([2, 1]));
    assert_eq!(send(files(3)).await?.json::<Value>()?, json!([0, 3]));
    assert_eq!(more_fields.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        more_fields.json::<Value>()?,
        json!({"detail": "Too many fields. Maximum number of fields is 2."})
    );
    assert_eq!(more_files.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        more_files.json::<Value>()?,
        json!({"detail": "Too many files. Maximum number of files is 3."})
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test]
async fn a_file_is_limited_to_a_mebibyte_by_default_and_answers_413_past_it() -> TestResult {
    let client = TestClient::start(
        app(InputLimits::default())?.post("/upload", |Form(upload): Form<Files>| async move {
            Json(json!(upload.file[0].size()))
        })?,
    )
    .await?
    .with_body_limit(4 * 1024 * 1024);
    let upload = |size: usize| TestMultipart::new().file("file", "a.bin", "", vec![0; size]);

    let at_limit = client
        .post("/upload")
        .multipart(&upload(1024 * 1024))
        .send()
        .await?;
    let past_limit = client
        .post("/upload")
        .multipart(&upload(1024 * 1024 + 1))
        .send()
        .await?;

    assert_eq!(at_limit.json::<Value>()?, json!(1024 * 1024));
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "File exceeded maximum size of 1024KB."})
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test]
async fn a_text_field_and_a_file_are_each_held_to_their_own_size() -> TestResult {
    let limits = InputLimits::default()
        .with_field_size_limit(3)
        .with_file_size_limit(1500);
    let client = TestClient::start(app(limits)?).await?;
    let send = |form: TestMultipart| {
        let client = &client;
        async move { client.post("/files").multipart(&form).send().await }
    };

    let at_limits = send(TestMultipart::new().text("name", "abc").file(
        "file",
        "a.bin",
        "",
        vec![0; 1500],
    ))
    .await?;
    let field_past = send(TestMultipart::new().text("name", "abcd")).await?;
    let file_past = send(TestMultipart::new().file("file", "a.bin", "", vec![0; 1501])).await?;

    assert_eq!(at_limits.json::<Value>()?, json!([1, 1]));
    assert_eq!(field_past.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        field_past.json::<Value>()?,
        json!({"detail": "Part exceeded maximum size of 3 bytes."})
    );
    assert_eq!(file_past.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        file_past.json::<Value>()?,
        json!({"detail": "File exceeded maximum size of 1500 bytes."})
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handshake_past_the_query_limit_is_refused_with_403() -> TestResult {
    let handler = |socket: WebSocket, Query(search): Query<Search>| async move {
        let mut connection = socket.accept().await?;
        connection.send_text(search.tag.len().to_string()).await?;
        Ok::<_, WebSocketDisconnect>(())
    };
    let app = App::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(2))
        .websocket("/feed", handler)?;
    let client = TestClient::start(app).await?;

    let mut accepted = client.websocket("/feed?tag=a&tag=b").connect().await?;
    let refused = client.websocket("/feed?tag=a&tag=b&tag=c").connect().await;

    assert_eq!(accepted.receive_text().await?, "2");
    match refused {
        Err(TestWebSocketError::Denied(response)) => {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("the handshake was accepted".into()),
    }
    client.stop().await;
    Ok(())
}
