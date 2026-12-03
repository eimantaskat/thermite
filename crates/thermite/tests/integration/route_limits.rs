use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{
    App, Form, InputLimits, Json, Method, Model, Query, Route, Router, StatusCode, TestClient,
    post, routes,
};
#[cfg(feature = "websocket")]
use thermite::{RouteError, TestWebSocketError, WebSocket, WebSocketDisconnect, websocket};

use crate::support::{RunningServer, TestResult};

const MIB: usize = 1024 * 1024;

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

fn bytes(count: usize) -> Vec<u8> {
    vec![b'a'; count]
}

async fn read() -> &'static str {
    "read"
}

async fn count_tags(Query(search): Query<Search>) -> Json<Value> {
    Json(json!(search.tag.len()))
}

async fn count_names(Form(fields): Form<Fields>) -> Json<Value> {
    Json(json!(fields.name.len()))
}

#[cfg(feature = "websocket")]
async fn feed(socket: WebSocket, Query(search): Query<Search>) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    connection.send_text(search.tag.len().to_string()).await
}

fn query(count: usize) -> String {
    vec!["tag=a"; count].join("&")
}

async fn status_of(
    client: &TestClient,
    path: &str,
    length: usize,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    Ok(client.post(path).body(bytes(length)).send().await?.status())
}

#[tokio::test]
async fn a_route_takes_a_body_past_the_servers_limit_up_to_its_own() -> TestResult {
    let app = App::new()
        .routes([Route::new(Method::POST, "/upload", read).body_limit(3 * MIB)])?
        .post("/other", read)?;
    let client = TestClient::start(app).await?;

    assert_eq!(
        status_of(&client, "/upload", 3 * MIB).await?,
        StatusCode::OK
    );
    assert_eq!(
        status_of(&client, "/upload", 3 * MIB + 1).await?,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(status_of(&client, "/other", 2 * MIB).await?, StatusCode::OK);
    assert_eq!(
        status_of(&client, "/other", 2 * MIB + 1).await?,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_route_refuses_a_body_under_the_servers_limit_past_its_own() -> TestResult {
    let app = App::new().routes([Route::new(Method::POST, "/small", read).body_limit(4)])?;
    let client = TestClient::start(app).await?;

    let at_limit = client.post("/small").body("abcd").send().await?;
    let past_limit = client.post("/small").body("abcde").send().await?;

    assert_eq!(at_limit.status(), StatusCode::OK);
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Content Too Large"})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_server_reads_a_body_under_the_limit_of_the_apps_route() -> TestResult {
    let app = App::new().routes([Route::new(Method::POST, "/small", read).body_limit(4)])?;
    let server = RunningServer::start_with(app, |server| server.with_body_limit(2)).await?;
    let client = reqwest::Client::new();

    let at_limit = client
        .post(server.url("/small"))
        .body("abcd")
        .send()
        .await?;
    let past_limit = client
        .post(server.url("/small"))
        .body("abcde")
        .send()
        .await?;

    assert_eq!(at_limit.status(), StatusCode::OK);
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    server.stop().await
}

#[tokio::test]
async fn a_routers_body_limit_reaches_its_routes_without_their_own() -> TestResult {
    let inner = Router::new()
        .prefix("/inner")
        .body_limit(6)
        .post("/default", read);
    let outer = Router::new()
        .prefix("/outer")
        .body_limit(4)
        .post("/default", read)
        .routes([Route::new(Method::POST, "/own", read).body_limit(8)])
        .include_router(inner);
    let client = TestClient::start(App::new().include_router(outer)?).await?;

    let cases = [
        ("/outer/default", 4, StatusCode::OK),
        ("/outer/default", 5, StatusCode::PAYLOAD_TOO_LARGE),
        ("/outer/own", 8, StatusCode::OK),
        ("/outer/own", 9, StatusCode::PAYLOAD_TOO_LARGE),
        ("/outer/inner/default", 6, StatusCode::OK),
        ("/outer/inner/default", 7, StatusCode::PAYLOAD_TOO_LARGE),
    ];
    for (path, length, status) in cases {
        assert_eq!(
            status_of(&client, path, length).await?,
            status,
            "{path} {length}"
        );
    }
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_routers_body_limit_leaves_its_websocket_routes_as_they_are() -> TestResult {
    let router = Router::new().body_limit(4).websocket("/feed", feed);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let mut socket = client.websocket("/feed?tag=a").connect().await?;

    assert_eq!(socket.receive_text().await?, "1");
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_routers_input_limits_reach_its_websocket_routes() -> TestResult {
    let router = Router::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(1))
        .websocket("/feed", feed);
    let client = TestClient::start(App::new().include_router(router)?).await?;

    let mut accepted = client.websocket("/feed?tag=a").connect().await?;
    let refused = client.websocket("/feed?tag=a&tag=b").connect().await;

    assert_eq!(accepted.receive_text().await?, "1");
    assert!(matches!(
        refused,
        Err(TestWebSocketError::Denied(response)) if response.status() == StatusCode::FORBIDDEN
    ));
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[test]
fn a_websocket_route_with_a_body_limit_is_refused() {
    let added = App::new().routes([Route::websocket("/feed", feed).body_limit(4)]);

    assert!(matches!(
        added,
        Err(RouteError::WebSocketBodyLimit { path }) if path == "/feed"
    ));
}

#[tokio::test]
async fn a_route_reads_under_its_own_input_limits_then_its_routers_then_the_apps() -> TestResult {
    let two = InputLimits::default().with_query_parameter_limit(2);
    let three = InputLimits::default().with_query_parameter_limit(3);
    let router = Router::new()
        .prefix("/router")
        .input_limits(three)
        .get("/default", count_tags)
        .routes([Route::new(Method::GET, "/own", count_tags).input_limits(two)]);
    let app = App::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(1))
        .get("/app", count_tags)?
        .include_router(router)?;
    let client = TestClient::start(app).await?;

    let cases = [
        ("/app", 1, StatusCode::OK),
        ("/app", 2, StatusCode::BAD_REQUEST),
        ("/router/own", 2, StatusCode::OK),
        ("/router/own", 3, StatusCode::BAD_REQUEST),
        ("/router/default", 3, StatusCode::OK),
        ("/router/default", 4, StatusCode::BAD_REQUEST),
    ];
    for (path, count, status) in cases {
        let response = client
            .get(format!("{path}?{}", query(count)))
            .send()
            .await?;
        assert_eq!(response.status(), status, "{path} {count}");
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn each_input_limit_comes_from_the_innermost_level_that_sets_it() -> TestResult {
    let router = Router::new()
        .prefix("/router")
        .input_limits(
            InputLimits::default()
                .with_field_size_limit(3 * MIB)
                .with_form_field_limit(2),
        )
        .post("/names", count_names)
        .get("/tags", count_tags)
        .routes([Route::new(Method::POST, "/own", count_names)
            .input_limits(InputLimits::default().with_form_field_limit(3))]);
    let app = App::new()
        .include_router(router)?
        // after the routes, which still take the limits they leave unset from here
        .input_limits(InputLimits::default().with_query_parameter_limit(1));
    let client = TestClient::start(app).await?;
    let names = |count: usize| vec![("name", "n"); count];

    let tags_at_app = client
        .get(format!("/router/tags?{}", query(1)))
        .send()
        .await?;
    let tags_past_app = client
        .get(format!("/router/tags?{}", query(2)))
        .send()
        .await?;
    let router_at_limit = client.post("/router/names").form(names(2)).send().await?;
    let router_past_limit = client.post("/router/names").form(names(3)).send().await?;
    let own_at_limit = client.post("/router/own").form(names(3)).send().await?;
    let own_past_limit = client.post("/router/own").form(names(4)).send().await?;

    assert_eq!(tags_at_app.status(), StatusCode::OK);
    assert_eq!(tags_past_app.status(), StatusCode::BAD_REQUEST);
    assert_eq!(router_at_limit.json::<Value>()?, json!(2));
    assert_eq!(router_past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(own_at_limit.json::<Value>()?, json!(3));
    assert_eq!(own_past_limit.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_router_raising_only_the_field_size_keeps_the_apps_query_limit() -> TestResult {
    let router = Router::new()
        .input_limits(InputLimits::default().with_field_size_limit(3 * MIB))
        .get("/tags", count_tags);
    let app = App::new()
        .input_limits(InputLimits::default().with_query_parameter_limit(10))
        .include_router(router)?;
    let client = TestClient::start(app).await?;

    let at_limit = client.get(format!("/tags?{}", query(10))).send().await?;
    let past_limit = client.get(format!("/tags?{}", query(11))).send().await?;

    assert_eq!(at_limit.json::<Value>()?, json!(10));
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    client.stop().await;
    Ok(())
}

#[post(
    "/names",
    body_limit = 4 * MIB,
    input_limits = InputLimits::default().with_form_field_limit(1)
)]
async fn names(Form(fields): Form<Fields>) -> Json<Value> {
    Json(json!(fields.name.len()))
}

#[cfg(feature = "websocket")]
#[websocket("/limited-feed", input_limits = InputLimits::default().with_query_parameter_limit(1))]
async fn limited_feed(
    socket: WebSocket,
    Query(search): Query<Search>,
) -> Result<(), WebSocketDisconnect> {
    feed(socket, Query(search)).await
}

#[tokio::test]
async fn the_route_attributes_set_the_body_and_input_limits() -> TestResult {
    let app = App::new()
        .routes(routes![names])?
        .post("/other-names", count_names)?;
    #[cfg(feature = "websocket")]
    let app = app.routes(routes![limited_feed])?;
    let client = TestClient::start(app).await?;
    let large_name = "a".repeat(3 * MIB);

    let one = client.post("/names").form([("name", "a")]).send().await?;
    let two = client
        .post("/names")
        .form([("name", "a"), ("name", "b")])
        .send()
        .await?;
    let large = client
        .post("/names")
        .form([("name", &large_name)])
        .send()
        .await?;
    let other_two = client
        .post("/other-names")
        .form([("name", "a"), ("name", "b")])
        .send()
        .await?;

    // one field padded with the empty pairs a form may hold, which count against no field limit
    let form_of_length = |length: usize| {
        let mut form = b"name=a".to_vec();
        form.resize(length, b'&');
        client
            .post("/names")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
    };
    assert_eq!(form_of_length(4 * MIB).await?.status(), StatusCode::OK);
    assert_eq!(
        form_of_length(4 * MIB + 1).await?.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(one.json::<Value>()?, json!(1));
    assert_eq!(two.status(), StatusCode::BAD_REQUEST);
    // past the field size, so the body itself was let in under the route's limit
    assert_eq!(large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        large.json::<Value>()?,
        json!({"detail": "Part exceeded maximum size of 1024KB."})
    );
    assert_eq!(other_two.json::<Value>()?, json!(2));
    #[cfg(feature = "websocket")]
    {
        let mut accepted = client.websocket("/limited-feed?tag=a").connect().await?;
        let refused = client
            .websocket("/limited-feed?tag=a&tag=b")
            .connect()
            .await;

        assert_eq!(accepted.receive_text().await?, "1");
        assert!(matches!(
            refused,
            Err(TestWebSocketError::Denied(response)) if response.status() == StatusCode::FORBIDDEN
        ));
    }
    client.stop().await;
    Ok(())
}
