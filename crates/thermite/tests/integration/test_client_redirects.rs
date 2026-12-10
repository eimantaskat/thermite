use std::convert::Infallible;
use std::future::{Future, ready};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Deserialize;
use thermite::http::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION};
use thermite::{
    App, Arguments, BackgroundTasks, FromRequest, Method, Model, Path, Redirect, Request,
    ResponseParts, SetCookie, StatusCode, TestClient, TestRequestError,
};

use crate::support::TestResult;

// what reached the app: the method, URL, body and the headers a redirect may change
struct Seen(String);

impl FromRequest for Seen {
    type Rejection = Infallible;

    fn from_request(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        let header = |name| {
            request
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("none")
        };
        ready(Ok(Self(format!(
            "{} {} body={} length={} type={} auth={} cookie={}",
            request.method(),
            host_and_uri(request),
            String::from_utf8_lossy(request.body()),
            header(CONTENT_LENGTH),
            header(CONTENT_TYPE),
            header(AUTHORIZATION),
            header(COOKIE),
        ))))
    }
}

fn host_and_uri(request: &Request) -> String {
    let host = request
        .headers()
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("none");
    format!("{host}{}", request.uri())
}

const METHODS: [Method; 3] = [Method::GET, Method::POST, Method::PUT];

fn app() -> Result<App, Box<dyn std::error::Error>> {
    let mut app = App::new();
    for method in METHODS.into_iter().chain([Method::HEAD]) {
        for status in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            app = app.route(
                method.clone(),
                format!("/redirect/{}", status.as_u16()),
                move |response: ResponseParts| async move {
                    let _ = response.set_cookie(&SetCookie::new("along", "way"));
                    Redirect::to("/echo?x=1").with_status(status)
                },
            )?;
        }
        app = app.route(method, "/echo", |Seen(seen): Seen| async move { seen })?;
    }
    Ok(app
        .get("/relative/page", || async { Redirect::to("../echo") })?
        .get("/elsewhere", || async {
            Redirect::to("https://other.test/echo")
        })?
        .get("/upgrade", || async {
            Redirect::to("https://testserver/echo")
        })?
        .get("/loop", || async { Redirect::to("/loop") })?
        .get("/no-location", || async { StatusCode::FOUND })?)
}

#[tokio::test]
async fn follows_a_redirect_as_httpx_does() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let mut seen = Vec::new();
    for status in [301, 302, 303, 307, 308] {
        for method in METHODS {
            let response = client
                .request(method.clone(), format!("/redirect/{status}"))
                .header(AUTHORIZATION, "Bearer t")
                .header(CONTENT_TYPE, "text/plain")
                .body("data")
                .send()
                .await?;
            client.clear_cookies();
            seen.push(format!("{status} {method}: {}", response.text()?));
        }
    }

    let kept = "body=data length=4 type=text/plain auth=Bearer t cookie=along=way";
    let dropped = "body= length=none type=text/plain auth=Bearer t cookie=along=way";
    assert_eq!(
        seen,
        [
            format!("301 GET: GET testserver/echo?x=1 {kept}"),
            format!("301 POST: GET testserver/echo?x=1 {dropped}"),
            format!("301 PUT: PUT testserver/echo?x=1 {kept}"),
            format!("302 GET: GET testserver/echo?x=1 {kept}"),
            format!("302 POST: GET testserver/echo?x=1 {dropped}"),
            format!("302 PUT: GET testserver/echo?x=1 {dropped}"),
            format!("303 GET: GET testserver/echo?x=1 {kept}"),
            format!("303 POST: GET testserver/echo?x=1 {dropped}"),
            format!("303 PUT: GET testserver/echo?x=1 {dropped}"),
            format!("307 GET: GET testserver/echo?x=1 {kept}"),
            format!("307 POST: POST testserver/echo?x=1 {kept}"),
            format!("307 PUT: PUT testserver/echo?x=1 {kept}"),
            format!("308 GET: GET testserver/echo?x=1 {kept}"),
            format!("308 POST: POST testserver/echo?x=1 {kept}"),
            format!("308 PUT: PUT testserver/echo?x=1 {kept}"),
        ]
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_head_request_stays_a_head_request() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let response = client.head("/redirect/303").send().await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.body().is_empty());
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn resolves_a_relative_location_and_drops_credentials_for_another_host() -> TestResult {
    let client = TestClient::start(app()?).await?;
    let authorized = |path| client.get(path).header(AUTHORIZATION, "Bearer t");

    let relative = authorized("/relative/page").send().await?;
    let elsewhere = authorized("/elsewhere").send().await?;
    let upgraded = authorized("/upgrade").send().await?;

    assert_eq!(
        relative.text()?,
        "GET testserver/echo body= length=none type=none auth=Bearer t cookie=none"
    );
    assert_eq!(
        elsewhere.text()?,
        "GET other.test/echo body= length=none type=none auth=none cookie=none"
    );
    assert_eq!(
        upgraded.text()?,
        "GET testserver/echo body= length=none type=none auth=Bearer t cookie=none"
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_a_redirect_as_it_is_when_told_not_to_follow_or_without_a_location() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let not_followed = client
        .get("/redirect/307")
        .follow_redirects(false)
        .send()
        .await?;
    let no_location = client.get("/no-location").send().await?;

    assert_eq!(not_followed.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(not_followed.headers()[LOCATION], "/echo?x=1");
    assert_eq!(client.cookie("along").as_deref(), Some("way"));
    assert_eq!(no_location.status(), StatusCode::FOUND);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn gives_up_after_twenty_redirects() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let error = client.get("/loop").send().await.err();
    let streamed = client.get("/loop").stream().await.err();

    let Some(error) = error else {
        return Err("the loop was answered".into());
    };
    assert_eq!(
        error.to_string(),
        "the app redirected more than 20 times, the last time to `https://testserver/loop`"
    );
    assert!(matches!(
        streamed,
        Some(TestRequestError::TooManyRedirects { .. })
    ));
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Hops {
    left: u32,
}

#[tokio::test]
async fn follows_twenty_redirects_and_gives_up_on_the_twenty_first() -> TestResult {
    let app = App::new().get("/hops/{left}", |Path(hops): Path<Hops>| async move {
        if hops.left == 0 {
            Ok("arrived")
        } else {
            Err(Redirect::to(format!("/hops/{}", hops.left - 1)))
        }
    })?;
    let client = TestClient::start(app).await?;

    let twenty = client.get("/hops/20").send().await?;
    let twenty_one = client.get("/hops/21").send().await.err();

    assert_eq!(twenty.text()?, "arrived");
    assert!(matches!(
        twenty_one,
        Some(TestRequestError::TooManyRedirects { .. })
    ));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn runs_the_background_tasks_of_every_redirect_before_giving_up() -> TestResult {
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ran);
    let app = App::new().get("/loop", move |tasks: BackgroundTasks| {
        let counted = Arc::clone(&counted);
        async move {
            tasks.add(async move {
                counted.fetch_add(1, Ordering::SeqCst);
            })?;
            Ok::<_, thermite::Error>(Redirect::to("/loop"))
        }
    })?;
    let client = TestClient::start(app).await?;

    let error = client.get("/loop").send().await.err();

    assert!(matches!(
        error,
        Some(TestRequestError::TooManyRedirects { .. })
    ));
    assert_eq!(ran.load(Ordering::SeqCst), 21);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_streamed_response_follows_redirects_too() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let mut response = client.get("/redirect/302").stream().await?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await {
        body.extend_from_slice(&chunk?);
    }

    assert_eq!(response.status(), StatusCode::OK);
    assert!(String::from_utf8(body)?.starts_with("GET testserver/echo?x=1"));
    client.stop().await;
    Ok(())
}
