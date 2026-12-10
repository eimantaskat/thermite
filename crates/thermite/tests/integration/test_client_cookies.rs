use std::time::Duration;

use thermite::http::header::COOKIE;
use thermite::{
    App, InvalidTestCookie, RequestInfo, ResponseParts, SetCookie, TestClient, TestCookie,
};
#[cfg(feature = "websocket")]
use thermite::{WebSocket, WebSocketDisconnect};

use crate::support::TestResult;

fn sent_cookies(request: &RequestInfo) -> String {
    request
        .headers()
        .get(COOKIE)
        .and_then(|cookies| cookies.to_str().ok())
        .unwrap_or("none")
        .to_owned()
}

async fn login(response: ResponseParts) {
    for cookie in [
        SetCookie::new("session", "abc"),
        SetCookie::new("scoped", "s1").path("/admin"),
        SetCookie::new("elsewhere", "y").domain("example.org"),
        SetCookie::new("gone", "z").max_age(Duration::ZERO),
    ] {
        let _ = response.set_cookie(&cookie);
    }
}

async fn login_both_ways(response: ResponseParts) {
    let _ = response.set_cookie(&SetCookie::new("plain", "p").secure(false));
    let _ = response.set_cookie(&SetCookie::new("session", "abc"));
}

async fn logout(response: ResponseParts) {
    let _ = response.delete_cookie(&SetCookie::new("session", ""));
}

async fn logout_scoped(response: ResponseParts) {
    let _ = response.delete_cookie(&SetCookie::new("scoped", "").path("/admin"));
}

async fn logout_plain(response: ResponseParts) {
    let _ = response.delete_cookie(&SetCookie::new("plain", ""));
    let _ = response.delete_cookie(&SetCookie::new("plain", "").secure(false));
}

async fn logout_plain_as_secure(response: ResponseParts) {
    let _ = response.delete_cookie(&SetCookie::new("plain", ""));
}

async fn echo(request: RequestInfo) -> String {
    sent_cookies(&request)
}

#[cfg(feature = "websocket")]
async fn report_cookies(
    socket: WebSocket,
    request: RequestInfo,
) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    connection.send_text(sent_cookies(&request)).await
}

fn app() -> Result<App, Box<dyn std::error::Error>> {
    let app = App::new()
        .get("/login", login)?
        .get("/login-both-ways", login_both_ways)?
        .get("/logout", logout)?
        .get("/logout-scoped", logout_scoped)?
        .get("/logout-plain", logout_plain)?
        .get("/logout-plain-as-secure", logout_plain_as_secure)?
        .get("/echo", echo)?
        .get("/admin/echo", echo)?;
    #[cfg(feature = "websocket")]
    let app = app.websocket("/socket", report_cookies)?;
    Ok(app)
}

#[tokio::test]
async fn sends_back_the_cookies_a_response_set_until_one_deletes_them() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let before = client.get("/echo").send().await?;
    client.get("/login").send().await?;
    let after = client.get("/echo").send().await?;
    let under_path = client.get("/admin/echo").send().await?;
    let held = client.cookie("session");
    client.get("/logout").send().await?;
    let logged_out = client.get("/echo").send().await?;

    assert_eq!(before.text()?, "none");
    assert_eq!(after.text()?, "session=abc");
    assert_eq!(under_path.text()?, "scoped=s1; session=abc");
    assert_eq!(held.as_deref(), Some("abc"));
    assert_eq!(logged_out.text()?, "none");
    assert_eq!(client.cookie("session"), None);
    assert_eq!(client.cookie("elsewhere"), None);
    assert_eq!(client.cookie("gone"), None);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn deletes_a_cookie_only_with_one_built_as_it_was_set() -> TestResult {
    let client = TestClient::start(app()?).await?;
    client.get("/login").send().await?;
    client
        .get("http://testserver/login-both-ways")
        .send()
        .await?;

    client.get("/logout").send().await?;
    let scoped_kept = client.get("/admin/echo").send().await?;
    client.get("/logout-scoped").send().await?;
    let scoped_deleted = client.get("/admin/echo").send().await?;
    client
        .get("http://testserver/logout-plain-as-secure")
        .send()
        .await?;
    let plain_kept = client.cookie("plain");
    client.get("http://testserver/logout-plain").send().await?;

    assert_eq!(scoped_kept.text()?, "scoped=s1; plain=p");
    assert_eq!(scoped_deleted.text()?, "plain=p");
    assert_eq!(plain_kept.as_deref(), Some("p"));
    assert_eq!(client.cookie("plain"), None);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn sends_a_secure_cookie_only_over_https_which_requests_use_unless_told_otherwise()
-> TestResult {
    let client = TestClient::start(app()?).await?;

    client.get("/login").send().await?;
    let secure = client.get("/echo").send().await?;
    let plain = client.get("http://testserver/echo").send().await?;
    let other_host = client.get("https://other.test/echo").send().await?;

    assert_eq!(secure.text()?, "session=abc");
    assert_eq!(plain.text()?, "none");
    assert_eq!(other_host.text()?, "none");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn keeps_only_the_cookies_made_not_secure_from_a_plain_response_and_sends_them_either_way()
-> TestResult {
    let client = TestClient::start(app()?).await?;

    client
        .get("http://testserver/login-both-ways")
        .send()
        .await?;
    let secure = client.get("/echo").send().await?;
    let plain = client.get("http://testserver/echo").send().await?;

    assert_eq!(secure.text()?, "plain=p");
    assert_eq!(plain.text()?, "plain=p");
    assert_eq!(client.cookie("session"), None);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_cookie_header_the_test_sets_replaces_the_clients_cookies() -> TestResult {
    let client = TestClient::start(app()?).await?;
    client.get("/login").send().await?;

    let own = client.get("/echo").header(COOKIE, "mine=1").send().await?;
    let held = client.get("/echo").send().await?;

    assert_eq!(own.text()?, "mine=1");
    assert_eq!(held.text()?, "session=abc");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_cookie_the_test_sets_goes_to_every_host_until_cleared() -> TestResult {
    let client = TestClient::start(app()?).await?;

    client.set_cookie(TestCookie::new("manual", "m"))?;
    client.set_cookie(TestCookie::new("manual", "n"))?;
    let here = client.get("/echo").send().await?;
    let elsewhere = client.get("http://other.test/echo").send().await?;
    let held = client.cookie("manual");
    client.clear_cookies();
    let cleared = client.get("/echo").send().await?;

    assert_eq!(here.text()?, "manual=n");
    assert_eq!(elsewhere.text()?, "manual=n");
    assert_eq!(held.as_deref(), Some("n"));
    assert_eq!(cleared.text()?, "none");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_cookie_the_test_sets_replaces_the_one_a_response_set_with_its_name_and_path()
-> TestResult {
    let client = TestClient::start(app()?).await?;

    client.get("/login").send().await?;
    client.set_cookie(TestCookie::new("session", "bob"))?;
    let replaced = client.get("/echo").send().await?;
    client.get("/login").send().await?;
    let replaced_back = client.get("/echo").send().await?;

    assert_eq!(replaced.status(), 200);
    assert_eq!(replaced.text()?, "session=bob");
    assert_eq!(replaced_back.text()?, "session=abc");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_cookie_the_test_sets_with_a_domain_and_path_goes_only_where_they_match() -> TestResult {
    let client = TestClient::start(app()?).await?;

    client.set_cookie(
        TestCookie::new("admin", "a")
            .domain("TestServer")
            .path("/admin"),
    )?;
    client.set_cookie(TestCookie::new("api", "b").domain("example.com"))?;
    let admin = client.get("/admin/echo").send().await?;
    let root = client.get("/echo").send().await?;
    let subdomain = client.get("https://api.example.com/echo").send().await?;
    let other = client.get("https://other.test/admin/echo").send().await?;

    assert_eq!(admin.text()?, "admin=a");
    assert_eq!(root.text()?, "none");
    assert_eq!(subdomain.text()?, "api=b");
    assert_eq!(other.text()?, "none");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_a_cookie_that_would_not_come_back_as_set_and_keeps_none_of_it() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let injected = client.set_cookie(TestCookie::new("session", "a; admin=1"));
    let control = client.set_cookie(TestCookie::new("session", "a\nb"));
    let named = client.set_cookie(TestCookie::new("a b", "x"));
    let domain = client.set_cookie(TestCookie::new("session", "x").domain(".testserver"));
    let path = client.set_cookie(TestCookie::new("session", "x").path("admin"));
    let quoted = client.set_cookie(TestCookie::new("quoted", "\"a b\""));
    let sent = client.get("/echo").send().await?;

    assert_eq!(
        injected,
        Err(InvalidTestCookie::Value {
            name: "session".to_owned()
        })
    );
    assert!(matches!(control, Err(InvalidTestCookie::Value { .. })));
    assert!(matches!(named, Err(InvalidTestCookie::Name { .. })));
    assert!(matches!(domain, Err(InvalidTestCookie::Domain { .. })));
    assert!(matches!(path, Err(InvalidTestCookie::Path { .. })));
    assert_eq!(quoted, Ok(()));
    assert_eq!(sent.text()?, "quoted=\"a b\"");
    client.stop().await;
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handshake_carries_the_cookies() -> TestResult {
    let client = TestClient::start(app()?).await?;
    client.get("/login").send().await?;

    let mut socket = client.websocket("/socket").connect().await?;

    assert_eq!(socket.receive_text().await?, "session=abc");
    client.stop().await;
    Ok(())
}
