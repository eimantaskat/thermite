use thermite::http::HeaderName;
use thermite::{
    App, Extension, RequestId, RequestIds, ServerError, StatusCode, TestClient, TestResponse,
    TrustedHostMiddleware, TrustedProxies,
};

use crate::support::TestResult;

const HEADER: &str = "x-request-id";

async fn read_id(Extension(id): Extension<RequestId>) -> String {
    id.to_string()
}

// a handler that panics is what one of these tests is about
#[allow(clippy::panic)]
async fn fail() -> String {
    panic!("handler failed");
}

fn app() -> Result<App, thermite::RouteError> {
    App::new()
        .get("/id", read_id)?
        .post("/id", read_id)?
        .get("/panic", fail)
}

// the test client's own address, so the requests it sends come from a trusted proxy
async fn trusting_client(
    app: App,
    ids: RequestIds,
) -> Result<TestClient, Box<dyn std::error::Error>> {
    Ok(TestClient::start(app)
        .await?
        .with_trusted_proxies(TrustedProxies::new(["127.0.0.1"])?)?
        .with_request_ids(ids.trust_incoming())?)
}

fn echoed(response: &TestResponse) -> &str {
    response.headers()[HEADER].to_str().unwrap_or_default()
}

#[tokio::test]
async fn hands_the_handler_the_id_the_response_echoes() -> TestResult {
    let client = TestClient::start(app()?)
        .await?
        .with_request_ids(RequestIds::new())?;

    let first = client.get("/id").send().await?;
    let second = client.get("/id").header(HEADER, "chosen").send().await?;

    assert_eq!(first.text()?, echoed(&first));
    assert_eq!(echoed(&first).len(), 36);
    assert_eq!(second.text()?, echoed(&second));
    assert_ne!(echoed(&second), "chosen");
    assert_ne!(echoed(&first), echoed(&second));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn keeps_a_trusted_id_up_to_its_length_and_replaces_one_past_it() -> TestResult {
    let ids = RequestIds::new().with_max_incoming_length(10)?;
    let client = trusting_client(app()?, ids).await?;

    let at_the_limit = client
        .get("/id")
        .header(HEADER, "abcde-1234")
        .send()
        .await?;
    let past_it = client
        .get("/id")
        .header(HEADER, "abcde-12345")
        .send()
        .await?;
    let unsafe_one = client.get("/id").header(HEADER, "a,b").send().await?;
    let sent_twice = client
        .get("/id")
        .header(HEADER, "abc")
        .header(HEADER, "abc")
        .send()
        .await?;

    assert_eq!(at_the_limit.text()?, "abcde-1234");
    assert_eq!(echoed(&at_the_limit), "abcde-1234");
    for replaced in [&past_it, &unsafe_one, &sent_twice] {
        assert_eq!(echoed(replaced).len(), 36);
        assert_eq!(replaced.text()?, echoed(replaced));
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_the_server_and_middleware_give_carry_the_id_too() -> TestResult {
    let app = app()?.middleware(TrustedHostMiddleware::new(["testserver"])?);
    let client = trusting_client(app, RequestIds::new())
        .await?
        .with_body_limit(4)
        .catch_panics();

    let too_large = client
        .post("/id")
        .header(HEADER, "large")
        .body("abcde")
        .send()
        .await?;
    let panicked = client.get("/panic").header(HEADER, "panic").send().await?;
    let wrong_host = client
        .get("http://evil.test/id")
        .header(HEADER, "host")
        .send()
        .await?;
    let missing = client
        .get("/missing")
        .header(HEADER, "missing")
        .send()
        .await?;

    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(echoed(&too_large), "large");
    assert_eq!(panicked.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(echoed(&panicked), "panic");
    assert_eq!(wrong_host.status(), StatusCode::BAD_REQUEST);
    assert_eq!(echoed(&wrong_host), "host");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(echoed(&missing), "missing");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn echoes_the_id_in_the_header_it_is_given() -> TestResult {
    let header = HeaderName::from_static("x-correlation-id");
    let ids = RequestIds::new().with_header(header.clone())?;
    let client = trusting_client(app()?, ids).await?;

    let response = client.get("/id").header(&header, "abc").send().await?;

    assert_eq!(response.text()?, "abc");
    assert_eq!(response.headers()[&header], "abc");
    assert!(!response.headers().contains_key(HEADER));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn gives_no_id_unless_asked() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let response = client.get("/id").header(HEADER, "abc").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!response.headers().contains_key(HEADER));
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn gives_a_websocket_handshake_an_id() -> TestResult {
    use thermite::{CloseCode, WebSocket, WebSocketDisconnect};

    async fn greet(
        socket: WebSocket,
        Extension(id): Extension<RequestId>,
    ) -> Result<(), WebSocketDisconnect> {
        let mut connection = socket.accept().await?;
        connection.send_text(id.to_string()).await?;
        Err(connection.close(CloseCode::NORMAL, "done").await)
    }

    let client = trusting_client(App::new().websocket("/ws", greet)?, RequestIds::new()).await?;

    let mut socket = client
        .websocket("/ws")
        .header(HEADER, "socket")
        .connect()
        .await?;

    assert_eq!(socket.headers()[HEADER], "socket");
    assert_eq!(socket.receive_text().await?, "socket");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn replaces_an_incoming_id_from_a_peer_that_is_no_trusted_proxy() -> TestResult {
    let client = TestClient::start(app()?)
        .await?
        .with_trusted_proxies(TrustedProxies::new(["10.0.0.1"])?)?
        .with_request_ids(RequestIds::new().trust_incoming())?;

    let response = client.get("/id").header(HEADER, "chosen").send().await?;

    assert_ne!(echoed(&response), "chosen");
    assert_eq!(response.text()?, echoed(&response));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_to_trust_incoming_ids_without_a_trusted_proxy() -> TestResult {
    let trusting = RequestIds::new().trust_incoming();

    let without_proxies = TestClient::start(app()?)
        .await?
        .with_request_ids(trusting.clone());
    let proxies_dropped = TestClient::start(app()?)
        .await?
        .with_trusted_proxies(TrustedProxies::any())?
        .with_request_ids(trusting)?
        .with_trusted_proxies(TrustedProxies::default());

    assert!(matches!(
        without_proxies,
        Err(ServerError::IncomingRequestIdsUntrusted)
    ));
    assert!(matches!(
        proxies_dropped,
        Err(ServerError::IncomingRequestIdsUntrusted)
    ));
    Ok(())
}
