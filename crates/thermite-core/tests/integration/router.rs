use std::sync::Arc;

use bytes::Bytes;
use http::{Method, StatusCode};
use thermite_core::{
    Arguments, BodyReading, InProcessServer, InputLimits, Parameter, Request, RequestHandler,
    Response, RouteDescription, RouteError, RouteHandler, Router, Schema,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::support::{RunningServer, TEST_TIMEOUT, TestResult, one_route, send_raw, text_response};

fn answering(body: &'static str) -> impl RouteHandler {
    move |_request: Request, _arguments: Arguments| async move { text_response(StatusCode::OK, body) }
}

fn echoing_parameter(name: &'static str) -> impl RouteHandler {
    move |_request: Request, arguments: Arguments| async move {
        let value = arguments
            .path(name)
            .and_then(|value| value.as_str())
            .unwrap_or("<missing>")
            .to_owned();
        Response::new(Bytes::from(value).into())
    }
}

fn described(method: Method, path: &str) -> RouteDescription {
    RouteDescription::new(method, path)
}

fn with_text_parameter(method: Method, path: &str, name: &str) -> RouteDescription {
    RouteDescription::new(method, path).parameter(Parameter::path(name, Schema::string()))
}

#[tokio::test]
async fn refuses_a_query_past_the_routers_input_limits_with_400() -> TestResult {
    let mut router = Router::new();
    router.set_input_limits(InputLimits::default().with_query_parameter_limit(1));
    router.route(
        described(Method::GET, "/items").parameter(Parameter::query("q", Schema::string())),
        answering("found"),
    )?;
    let server = InProcessServer::start(router).await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let at_limit = server.send(get("/items?q=a")?).await?;
    let past_limit = server.send(get("/items?q=a&q=b")?).await?;

    assert_eq!(at_limit.body(), "found");
    assert_eq!(past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        past_limit.body(),
        r#"{"detail":"Too many query parameters. Maximum number of query parameters is 1."}"#
    );
    Ok(())
}

#[tokio::test]
async fn dispatches_requests_by_method_and_path() -> TestResult {
    let mut router = Router::new();
    router.route(described(Method::GET, "/items"), answering("list"))?;
    router.route(described(Method::POST, "/items"), answering("create"))?;
    router.route(described(Method::GET, "/users"), answering("users"))?;
    let server = RunningServer::start(router).await?;
    let client = reqwest::Client::new();

    let listed = client.get(server.url("/items")).send().await?;
    let created = client.post(server.url("/items")).send().await?;
    let users = client.get(server.url("/users?active=true")).send().await?;

    assert_eq!(listed.text().await?, "list");
    assert_eq!(created.text().await?, "create");
    assert_eq!(users.text().await?, "users");
    server.stop().await
}

#[tokio::test]
async fn passes_decoded_path_parameters_to_the_handler() -> TestResult {
    let router = one_route(
        with_text_parameter(Method::GET, "/items/{item_id}", "item_id"),
        echoing_parameter("item_id"),
    )?;
    let server = RunningServer::start(router).await?;

    let response = reqwest::get(server.url("/items/hello%20world")).await?;

    assert_eq!(response.text().await?, "hello world");
    server.stop().await
}

#[tokio::test]
async fn returns_404_with_a_detail_body_when_no_route_matches() -> TestResult {
    let router = one_route(described(Method::GET, "/items"), answering("list"))?;
    let server = RunningServer::start(router).await?;

    for path in ["/users", "/items/", "/items/5"] {
        let response = reqwest::get(server.url(path)).await?;

        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(response.text().await?, r#"{"detail":"Not Found"}"#);
    }
    server.stop().await
}

#[tokio::test]
async fn returns_405_with_the_allowed_methods_when_only_the_method_differs() -> TestResult {
    let mut router = Router::new();
    router.route(described(Method::GET, "/items"), answering("list"))?;
    router.route(described(Method::POST, "/items"), answering("create"))?;
    let server = RunningServer::start(router).await?;

    let response = reqwest::Client::new()
        .delete(server.url("/items"))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()["allow"], "GET, HEAD, POST");
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(response.text().await?, r#"{"detail":"Method Not Allowed"}"#);
    server.stop().await
}

#[tokio::test]
async fn a_literal_route_wins_over_a_parameter_route_registered_before_it() -> TestResult {
    let mut router = Router::new();
    router.route(
        with_text_parameter(Method::GET, "/users/{user_id}", "user_id"),
        echoing_parameter("user_id"),
    )?;
    router.route(
        described(Method::GET, "/users/me"),
        answering("current user"),
    )?;
    let server = RunningServer::start(router).await?;

    let me = reqwest::get(server.url("/users/me")).await?;
    let other = reqwest::get(server.url("/users/42")).await?;

    assert_eq!(me.text().await?, "current user");
    assert_eq!(other.text().await?, "42");
    server.stop().await
}

#[tokio::test]
async fn falls_back_to_a_parameter_route_that_accepts_the_method() -> TestResult {
    let mut router = Router::new();
    router.route(
        described(Method::GET, "/users/me"),
        answering("current user"),
    )?;
    router.route(
        with_text_parameter(Method::DELETE, "/users/{user_id}", "user_id"),
        echoing_parameter("user_id"),
    )?;
    let server = RunningServer::start(router).await?;

    let response = reqwest::Client::new()
        .delete(server.url("/users/me"))
        .send()
        .await?;

    assert_eq!(response.text().await?, "me");
    server.stop().await
}

#[tokio::test]
async fn answers_head_from_a_get_route_without_sending_the_body() -> TestResult {
    let router = one_route(described(Method::GET, "/items"), answering("list"))?;
    let server = RunningServer::start(router).await?;

    let mut stream = TcpStream::connect(server.address).await?;
    stream
        .write_all(b"HEAD /items HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
        .await?;
    let mut response = String::new();
    timeout(TEST_TIMEOUT, stream.read_to_string(&mut response)).await??;

    assert!(
        response.starts_with("HTTP/1.1 200"),
        "unexpected response: {response}"
    );
    assert!(
        response.ends_with("\r\n\r\n"),
        "HEAD response has a body: {response}"
    );
    server.stop().await
}

#[test]
fn rejects_a_route_matching_the_same_requests_as_an_existing_one() -> TestResult {
    let mut router = Router::new();
    router.route(
        with_text_parameter(Method::GET, "/items/{item_id}", "item_id"),
        answering("get"),
    )?;
    router.route(
        with_text_parameter(Method::DELETE, "/items/{name}", "name"),
        answering("delete"),
    )?;

    let error = router
        .route(
            with_text_parameter(Method::GET, "/items/{name}", "name"),
            answering("again"),
        )
        .err();

    assert_eq!(
        error,
        Some(RouteError::Conflict {
            method: Method::GET,
            path: "/items/{name}".to_owned(),
            existing: "/items/{item_id}".to_owned(),
        })
    );
    Ok(())
}

#[tokio::test]
async fn keeps_serving_its_routes_after_one_fails_to_register() -> TestResult {
    let mut router = Router::new();
    router.route(described(Method::GET, "/items"), answering("list"))?;

    let failed = router.route(described(Method::GET, "/items"), answering("never"));
    let server = RunningServer::start(router).await?;
    let response = reqwest::get(server.url("/items")).await?;

    assert!(matches!(failed, Err(RouteError::Conflict { .. })));
    assert_eq!(response.text().await?, "list");
    server.stop().await
}

#[tokio::test]
async fn serves_a_prefixed_route_with_the_path_parameters_of_prefix_and_route() -> TestResult {
    let description = RouteDescription::new(Method::GET, "/items/{item_id}")
        .with_prefix("/{user_id}")
        .with_prefix("/users")
        .parameter(Parameter::path("user_id", Schema::string()))
        .parameter(Parameter::path("item_id", Schema::string()));
    let router = one_route(
        description,
        |_request: Request, arguments: Arguments| async move {
            let value = |name| {
                arguments
                    .path(name)
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            };
            Response::new(Bytes::from(format!("{} {}", value("user_id"), value("item_id"))).into())
        },
    )?;
    let server = RunningServer::start(router).await?;

    let response = reqwest::get(server.url("/users/ada/items/7")).await?;

    assert_eq!(response.text().await?, "ada 7");
    server.stop().await
}

#[test]
fn route_errors_name_the_offending_path() {
    let messages = ["items", "/items/{id", "/{id}/{id}"].map(|path| {
        one_route(described(Method::GET, path), answering(""))
            .err()
            .map(|error| error.to_string())
    });
    let conflict = one_route(described(Method::GET, "/items"), answering(""))
        .and_then(|mut router| router.route(described(Method::GET, "/items"), answering("")))
        .err()
        .map(|error| error.to_string());
    let prefixes = ["users", "/users/", "/"].map(|prefix| {
        one_route(
            described(Method::GET, "/items").with_prefix(prefix),
            answering(""),
        )
        .err()
        .map(|error| error.to_string())
    });

    assert_eq!(
        messages,
        [
            Some("path `items` must start with `/`".to_owned()),
            Some("path `/items/{id` has an invalid parameter segment `{id`".to_owned()),
            Some("path `/{id}/{id}` uses the parameter `id` more than once".to_owned()),
        ]
    );
    assert_eq!(
        conflict.as_deref(),
        Some("GET `/items` matches the same requests as the route `/items`")
    );
    assert_eq!(
        prefixes,
        [
            Some(
                "prefix `users` of `users/items` must start with `/` and must not end with `/`"
                    .to_owned()
            ),
            Some(
                "prefix `/users/` of `/users//items` must start with `/` and must not end with `/`"
                    .to_owned()
            ),
            Some(
                "prefix `/` of `//items` must start with `/` and must not end with `/`".to_owned()
            ),
        ]
    );
}

fn head(method: Method, uri: &str) -> Result<http::request::Parts, http::Error> {
    Ok(http::Request::builder()
        .method(method)
        .uri(uri)
        .body(())?
        .into_parts()
        .0)
}

fn limit(router: &Router, head: &http::request::Parts) -> Option<usize> {
    let reading = router.body_reading(head);
    assert!(!reading.is_streamed());
    reading.limit()
}

#[test]
fn answers_the_body_limit_of_the_route_a_head_matches() -> TestResult {
    let mut router = Router::new();
    router.route(
        described(Method::POST, "/uploads/{name}")
            .parameter(Parameter::path("name", Schema::string()))
            .with_body_limit(8),
        answering("uploaded"),
    )?;
    router.route(
        described(Method::GET, "/files").with_body_limit(0),
        answering("files"),
    )?;
    router.route(described(Method::POST, "/items"), answering("created"))?;
    let mut handshake = head(Method::GET, "/files")?;
    handshake.headers.insert("connection", "upgrade".parse()?);
    handshake.headers.insert("upgrade", "websocket".parse()?);

    assert_eq!(limit(&router, &head(Method::POST, "/uploads/a")?), Some(8));
    assert_eq!(limit(&router, &head(Method::HEAD, "/files")?), Some(0));
    assert_eq!(limit(&router, &head(Method::POST, "/items")?), None);
    assert_eq!(limit(&router, &head(Method::PUT, "/uploads/a")?), None);
    assert_eq!(limit(&router, &head(Method::POST, "/missing")?), None);
    // the server's limit holds until the router answers the path with 400
    assert_eq!(limit(&router, &head(Method::POST, "/uploads/%zz")?), None);
    assert_eq!(limit(&router, &handshake), None);
    Ok(())
}

#[test]
fn answers_the_body_read_timeout_of_the_route_a_head_matches() -> TestResult {
    let mut router = Router::new();
    router.route(
        described(Method::POST, "/slow")
            .with_body_read_timeout(std::time::Duration::from_secs(600)),
        answering("slow"),
    )?;
    router.route(
        described(Method::POST, "/off").with_body_read_timeout(None),
        answering("off"),
    )?;
    router.route(described(Method::POST, "/items"), answering("created"))?;

    let reading = |path| -> Result<BodyReading, http::Error> {
        Ok(router.body_reading(&head(Method::POST, path)?))
    };
    let default = BodyReading::default();
    assert_eq!(
        reading("/slow")?,
        default.with_read_timeout(std::time::Duration::from_secs(600))
    );
    assert_eq!(reading("/off")?, default.with_read_timeout(None));
    assert_eq!(reading("/items")?, default);
    assert_eq!(reading("/missing")?, default);
    Ok(())
}

#[test]
fn a_router_without_route_body_limits_leaves_every_request_to_the_server() -> TestResult {
    let router = one_route(described(Method::POST, "/items"), answering("created"))?;

    assert_eq!(limit(&router, &head(Method::POST, "/items")?), None);
    Ok(())
}

#[tokio::test]
async fn a_route_reads_its_body_under_its_own_limit_over_the_wire() -> TestResult {
    let mut router = Router::new();
    router.route(
        described(Method::POST, "/larger").with_body_limit(8),
        answering("larger"),
    )?;
    router.route(
        described(Method::POST, "/smaller").with_body_limit(2),
        answering("smaller"),
    )?;
    router.route(described(Method::POST, "/server"), answering("server"))?;
    let server =
        RunningServer::start_configured(|server| server.with_body_limit(4), router).await?;
    let client = reqwest::Client::new();
    let post = |path: &str, body: &'static str| client.post(server.url(path)).body(body).send();

    let larger_at_limit = post("/larger", "abcdefgh").await?;
    let larger_past_limit = post("/larger", "abcdefghi").await?;
    let smaller_at_limit = post("/smaller", "ab").await?;
    let smaller_past_limit = post("/smaller", "abc").await?;
    let server_at_limit = post("/server", "abcd").await?;
    let server_past_limit = post("/server", "abcde").await?;
    let streamed_past_limit = send_raw(
        server.address,
        b"POST /larger HTTP/1.1\r\nhost: x\r\ntransfer-encoding: chunked\r\n\r\n5\r\nabcde\r\n4\r\nfghi\r\n0\r\n\r\n",
    )
    .await?;
    // refused from the declared length alone, before any of the body is sent
    let declared_past_limit = send_raw(
        server.address,
        b"POST /larger HTTP/1.1\r\nhost: x\r\ncontent-length: 9\r\n\r\n",
    )
    .await?;

    assert_eq!(larger_at_limit.text().await?, "larger");
    assert_eq!(larger_past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(smaller_at_limit.text().await?, "smaller");
    assert_eq!(smaller_past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        smaller_past_limit.text().await?,
        r#"{"detail":"Content Too Large"}"#
    );
    assert_eq!(server_at_limit.text().await?, "server");
    assert_eq!(server_past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        streamed_past_limit.starts_with("HTTP/1.1 413"),
        "{streamed_past_limit}"
    );
    assert!(
        declared_past_limit.starts_with("HTTP/1.1 413"),
        "{declared_past_limit}"
    );
    server.stop().await
}

#[tokio::test]
async fn a_route_reads_its_query_under_its_own_input_limits() -> TestResult {
    let mut router = Router::new();
    router.set_input_limits(InputLimits::default().with_query_parameter_limit(1));
    router.route(
        described(Method::GET, "/own")
            .parameter(Parameter::query("q", Schema::string()))
            .with_input_limits(InputLimits::default().with_query_parameter_limit(2)),
        answering("own"),
    )?;
    router.route(
        described(Method::GET, "/router").parameter(Parameter::query("q", Schema::string())),
        answering("router"),
    )?;
    let server = InProcessServer::start(router).await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let own_at_limit = server.send(get("/own?q=a&r=b")?).await?;
    let own_past_limit = server.send(get("/own?q=a&r=b&s=c")?).await?;
    let router_past_limit = server.send(get("/router?q=a&r=b")?).await?;

    assert_eq!(own_at_limit.body(), "own");
    assert_eq!(own_past_limit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        own_past_limit.body(),
        r#"{"detail":"Too many query parameters. Maximum number of query parameters is 2."}"#
    );
    assert_eq!(router_past_limit.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn a_route_takes_the_input_limits_it_leaves_unset_from_the_router_set_after_it() -> TestResult
{
    let mut router = Router::new();
    router.route(
        described(Method::GET, "/own")
            .parameter(Parameter::query("q", Schema::string()))
            .with_input_limits(InputLimits::default().with_form_field_limit(5)),
        answering("own"),
    )?;
    router.set_input_limits(
        InputLimits::default()
            .with_query_parameter_limit(1)
            .with_form_field_limit(0),
    );
    let server = InProcessServer::start(router).await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let at_router_limit = server.send(get("/own?q=a")?).await?;
    let past_router_limit = server.send(get("/own?q=a&r=b")?).await?;

    assert_eq!(at_router_limit.body(), "own");
    assert_eq!(past_router_limit.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

// written whole and read until the server closes, as `connection: close` asks
async fn exchange(
    server: &RunningServer,
    head: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    exchange_with_body(server, head, "").await
}

async fn exchange_with_body(
    server: &RunningServer,
    head: &str,
    body: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(server.address).await?;
    stream
        .write_all(format!("{head}connection: close\r\n\r\n{body}").as_bytes())
        .await?;
    let mut response = String::new();
    timeout(TEST_TIMEOUT, stream.read_to_string(&mut response)).await??;
    Ok(response)
}

#[tokio::test]
async fn answers_400_on_the_wire_to_a_second_cookie_or_authorization_header() -> TestResult {
    let server = RunningServer::start(one_route(
        described(Method::GET, "/items"),
        answering("items"),
    )?)
    .await?;

    let cookies = exchange(
        &server,
        "GET /items HTTP/1.1\r\nhost: x\r\ncookie: a=1\r\ncookie: b=2\r\n",
    )
    .await?;
    let authorizations = exchange(
        &server,
        "GET /missing HTTP/1.1\r\nhost: x\r\nauthorization: Bearer a\r\nAuthorization: Bearer a\r\n",
    )
    .await?;
    let once = exchange(
        &server,
        "GET /items HTTP/1.1\r\nhost: x\r\ncookie: a=1; a=2\r\nauthorization: Bearer a\r\n",
    )
    .await?;

    assert!(
        cookies.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{cookies}"
    );
    assert!(cookies.ends_with(r#"{"detail":"The Cookie header must be sent only once."}"#));
    assert!(authorizations.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    assert!(
        authorizations
            .ends_with(r#"{"detail":"The Authorization header must be sent only once."}"#)
    );
    assert!(once.starts_with("HTTP/1.1 200 OK\r\n"), "{once}");
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_path_with_a_bad_escape_or_bad_utf8_before_routing() -> TestResult {
    let server = RunningServer::start(one_route(
        with_text_parameter(Method::GET, "/items/{name}", "name"),
        echoing_parameter("name"),
    )?)
    .await?;

    let bad_escape = exchange(&server, "GET /items/%zz HTTP/1.1\r\nhost: x\r\n").await?;
    let lone_percent = exchange(&server, "GET /items/100% HTTP/1.1\r\nhost: x\r\n").await?;
    let bad_utf8 = exchange(&server, "GET /missing/%C3 HTTP/1.1\r\nhost: x\r\n").await?;
    let decoded = exchange(&server, "GET /items/caf%C3%A9%2F HTTP/1.1\r\nhost: x\r\n").await?;

    for response in [&bad_escape, &lone_percent] {
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "{response}"
        );
        assert!(response.ends_with(r#"{"detail":"Invalid percent escape in the path."}"#));
    }
    assert!(bad_utf8.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    assert!(bad_utf8.ends_with(r#"{"detail":"Invalid UTF-8 in the path."}"#));
    assert!(decoded.ends_with("café/"), "{decoded}");
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_raw_non_ascii_byte_in_the_request_target_before_routing() -> TestResult {
    let server = RunningServer::start(one_route(
        with_text_parameter(Method::GET, "/items/{name}", "name"),
        echoing_parameter("name"),
    )?)
    .await?;

    let in_path = exchange(&server, "GET /items/caf\u{e9} HTTP/1.1\r\nhost: x\r\n").await?;
    let unrouted = exchange(&server, "GET /missing/\u{e9} HTTP/1.1\r\nhost: x\r\n").await?;
    let in_query = exchange(&server, "GET /items/cafe?q=\u{e9} HTTP/1.1\r\nhost: x\r\n").await?;
    let escaped = exchange(
        &server,
        "GET /items/caf%C3%A9?q=%C3%A9 HTTP/1.1\r\nhost: x\r\n",
    )
    .await?;

    for response in [&in_path, &unrouted, &in_query] {
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "{response}"
        );
        assert!(
            response.ends_with(r#"{"detail":"Non-ASCII character in the request target."}"#),
            "{response}"
        );
    }
    assert!(escaped.ends_with("caf\u{e9}"), "{escaped}");
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_non_ascii_target_in_process_as_on_the_wire() -> TestResult {
    let server = InProcessServer::start(one_route(
        described(Method::GET, "/items"),
        answering("items"),
    )?)
    .await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let refused = server.send(get("/items?q=\u{e9}")?).await?;
    let ascii = server.send(get("/items?q=e")?).await?;

    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.body(),
        r#"{"detail":"Non-ASCII character in the request target."}"#
    );
    assert_eq!(ascii.body(), "items");
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_query_with_a_bad_escape_when_the_route_reads_it() -> TestResult {
    let mut router = Router::new();
    router.route(
        described(Method::GET, "/search").parameter(Parameter::query("q", Schema::string())),
        answering("search"),
    )?;
    router.route(described(Method::GET, "/plain"), answering("plain"))?;
    let server = InProcessServer::start(router).await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let read = server.send(get("/search?q=a&other=%FF")?).await?;
    let ignored = server.send(get("/plain?q=%zz")?).await?;

    assert_eq!(read.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read.body(),
        r#"{"detail":"Invalid UTF-8 in the query string."}"#
    );
    assert_eq!(ignored.body(), "plain");
    Ok(())
}

#[test]
fn refuses_a_route_path_with_a_bad_escape() {
    let mut router = Router::new();

    assert_eq!(
        router
            .route(described(Method::GET, "/items/100%"), answering("x"))
            .err(),
        Some(RouteError::InvalidPercentEncoding {
            path: "/items/100%".to_owned(),
            segment: "100%".to_owned()
        })
    );
}

fn with_json_body() -> RouteDescription {
    described(Method::POST, "/items").body(Schema::integer())
}

#[tokio::test]
async fn answers_415_on_the_wire_to_a_body_sent_without_a_json_media_type() -> TestResult {
    let server = RunningServer::start(one_route(with_json_body(), answering("items"))?).await?;

    let post = |content_type: &str, body: &'static str| {
        format!(
            "POST /items HTTP/1.1\r\nhost: x\r\n{content_type}content-length: {}\r\n",
            body.len()
        )
    };
    let without = exchange_with_body(&server, &post("", "5"), "5").await?;
    let as_text =
        exchange_with_body(&server, &post("content-type: text/plain\r\n", "5"), "5").await?;
    let empty = exchange(&server, &post("content-type: text/plain\r\n", "")).await?;
    let json = exchange_with_body(
        &server,
        &post("content-type: application/json\r\n", "5"),
        "5",
    )
    .await?;

    for response in [&without, &as_text] {
        assert!(
            response.starts_with("HTTP/1.1 415 Unsupported Media Type\r\n"),
            "{response}"
        );
        assert!(
            response
                .ends_with(r#"{"detail":"Unsupported Media Type. Expected application/json."}"#)
        );
    }
    assert!(
        empty.starts_with("HTTP/1.1 422 Unprocessable Entity\r\n"),
        "{empty}"
    );
    assert!(json.starts_with("HTTP/1.1 200 OK\r\n"), "{json}");
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_second_content_type_header() -> TestResult {
    let server = InProcessServer::start(one_route(with_json_body(), answering("items"))?).await?;

    let response = server
        .send(
            http::Request::builder()
                .method(Method::POST)
                .uri("/items")
                .header("content-type", "application/json")
                .header("content-type", "application/json")
                .body(Bytes::from_static(b"5"))?,
        )
        .await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.body(),
        r#"{"detail":"The Content-Type header must be sent only once."}"#
    );
    Ok(())
}

// a middleware sending each request on to `/to/...`, after the server chose the body limit by the path as it arrived
struct Rewriting(Arc<Router>);

impl RequestHandler for Rewriting {
    fn call(
        self: &Arc<Self>,
        mut request: Request,
    ) -> impl Future<Output = Response> + Send + 'static {
        let router = Arc::clone(&self.0);
        async move {
            if let Ok(uri) = format!("/to{}", request.uri().path()).parse() {
                *request.uri_mut() = uri;
            }
            router.handle(request).await
        }
    }

    fn body_reading(&self, head: &http::request::Parts) -> BodyReading {
        self.0.body_reading(head)
    }
}

// each route at its path, and again under `/to`, where requests are rewritten to
fn rewriting(pairs: Vec<(RouteDescription, RouteDescription)>) -> Result<Rewriting, RouteError> {
    let mut router = Router::new();
    for (arriving, rewritten) in pairs {
        router.route(arriving, answering("not rewritten"))?;
        router.route(rewritten, echoing_body())?;
    }
    Ok(Rewriting(Arc::new(router)))
}

fn echoing_body() -> impl RouteHandler {
    |request: Request, _arguments: Arguments| async move { Response::new(request.body().clone().into()) }
}

fn post_limited(path: &str, limit: Option<usize>) -> RouteDescription {
    let description = described(Method::POST, path);
    match limit {
        Some(limit) => description.with_body_limit(limit),
        None => description,
    }
}

#[tokio::test]
async fn a_path_rewritten_by_a_middleware_is_held_to_the_smaller_body_limit() -> TestResult {
    let server = RunningServer::start_configured(
        |server| server.with_body_limit(4),
        rewriting(vec![
            (
                post_limited("/large", Some(64)),
                post_limited("/to/large", Some(3)),
            ),
            (
                post_limited("/large-to-plain", Some(64)),
                post_limited("/to/large-to-plain", None),
            ),
            (
                post_limited("/small", Some(3)),
                post_limited("/to/small", Some(64)),
            ),
        ])?,
    )
    .await?;
    let post = async |path: &str, body: &str| {
        let head = format!(
            "POST {path} HTTP/1.1\r\nhost: x\r\ncontent-length: {}\r\n",
            body.len()
        );
        exchange_with_body(&server, &head, body).await
    };

    let lowered_at = post("/large", "123").await?;
    let lowered_past = post("/large", "1234").await?;
    let to_the_server_limit_at = post("/large-to-plain", "1234").await?;
    let to_the_server_limit_past = post("/large-to-plain", "12345").await?;
    let raised_past = post("/small", "1234").await?;

    assert!(lowered_at.ends_with("\r\n\r\n123"), "{lowered_at}");
    assert!(
        to_the_server_limit_at.ends_with("\r\n\r\n1234"),
        "{to_the_server_limit_at}"
    );
    for response in [&lowered_past, &to_the_server_limit_past, &raised_past] {
        assert!(
            response.starts_with("HTTP/1.1 413 Payload Too Large\r\n"),
            "{response}"
        );
        assert!(response.ends_with(r#"{"detail":"Content Too Large"}"#));
    }
    server.stop().await
}

#[cfg(feature = "multipart")]
mod streamed_and_rewritten {
    use super::*;

    const FORM: &str =
        "--b\r\ncontent-disposition: form-data; name=\"name\"\r\n\r\nada\r\n--b--\r\n";

    fn form_route(path: &str, limit: Option<usize>) -> RouteDescription {
        let schema = Schema::object([thermite_core::Field::new("name", Schema::string())]);
        post_limited(path, limit).form_body(schema)
    }

    // a form sent to `/form`, which the server reads as it arrives, and which a middleware sends to `rewritten`
    async fn send_form(
        rewritten: RouteDescription,
        server_limit: usize,
    ) -> Result<http::Response<Bytes>, Box<dyn std::error::Error>> {
        let handler = rewriting(vec![(form_route("/form", Some(1024)), rewritten)])?;
        let server = InProcessServer::start(handler)
            .await?
            .with_body_limit(server_limit);
        let request = http::Request::builder()
            .method(Method::POST)
            .uri("/form")
            .header("content-type", "multipart/form-data; boundary=b")
            .body(Bytes::from_static(FORM.as_bytes()))?;
        Ok(server.send(request).await?)
    }

    #[tokio::test]
    async fn is_held_to_the_limit_of_the_form_route_it_was_sent_to() -> TestResult {
        let at = send_form(form_route("/to/form", Some(FORM.len())), 4096).await?;
        let past = send_form(form_route("/to/form", Some(FORM.len() - 1)), 4096).await?;

        assert_eq!(at.status(), StatusCode::OK, "{:?}", at.body());
        assert_eq!(past.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(past.body(), r#"{"detail":"Content Too Large"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn is_held_to_the_servers_limit_by_a_form_route_without_its_own() -> TestResult {
        let at = send_form(form_route("/to/form", None), FORM.len()).await?;
        let past = send_form(form_route("/to/form", None), FORM.len() - 1).await?;

        assert_eq!(at.status(), StatusCode::OK, "{:?}", at.body());
        assert_eq!(past.status(), StatusCode::PAYLOAD_TOO_LARGE);
        Ok(())
    }

    #[tokio::test]
    async fn reaches_a_route_that_reads_no_form_whole() -> TestResult {
        let raw = send_form(post_limited("/to/form", None), 4096).await?;
        let past = send_form(post_limited("/to/form", None), FORM.len() - 1).await?;
        let json = send_form(post_limited("/to/form", None).body(Schema::string()), 4096).await?;

        assert_eq!(raw.body(), FORM);
        assert_eq!(past.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        Ok(())
    }

    #[tokio::test]
    async fn sent_to_no_route_answers_404() -> TestResult {
        let response = send_form(post_limited("/to/elsewhere", None), 4096).await?;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }
}

#[cfg(feature = "rate-limit")]
#[tokio::test]
async fn a_route_with_a_rate_limit_answers_429_past_it_before_reading_its_parameters() -> TestResult
{
    let limit = thermite_core::RateLimit::builder(1, std::time::Duration::from_secs(60)).build()?;
    let router = one_route(
        described(Method::GET, "/items").parameter(Parameter::query("q", Schema::integer())),
        answering("found"),
    )?;
    let mut limited = Router::new();
    limited.route(
        described(Method::GET, "/items")
            .parameter(Parameter::query("q", Schema::integer()))
            .with_rate_limit(limit),
        answering("found"),
    )?;
    let open = InProcessServer::start(router).await?;
    let limited = InProcessServer::start(limited).await?;
    let get = |uri: &'static str| http::Request::builder().uri(uri).body(Bytes::new());

    let first = limited.send(get("/items?q=1")?).await?;
    let invalid = limited.send(get("/items?q=x")?).await?;
    let unlimited = [
        open.send(get("/items?q=1")?).await?,
        open.send(get("/items?q=1")?).await?,
    ];

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(invalid.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(invalid.headers()[http::header::RETRY_AFTER], "60");
    assert_eq!(
        unlimited.map(|response| response.status()),
        [StatusCode::OK; 2]
    );
    Ok(())
}
