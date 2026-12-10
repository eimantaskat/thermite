// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::convert::Infallible;

use thermite::http::header::{LOCATION, SET_COOKIE};
use thermite::{
    App, Dependency, Depends, Handler, HttpError, Json, Redirect, ResponseParts, SetCookie,
    StatusCode, TestClient,
};

use crate::support::TestResult;

#[derive(Clone)]
struct Session;

impl Dependency for Session {
    type Needs = ResponseParts;
    type Rejection = Infallible;

    async fn resolve(response: ResponseParts) -> Result<Self, Infallible> {
        let _ = response.set_cookie(&SetCookie::new("session", "renewed"));
        Ok(Self)
    }
}

#[derive(Clone)]
struct Refused;

impl Dependency for Refused {
    type Needs = ResponseParts;
    type Rejection = HttpError;

    async fn resolve(response: ResponseParts) -> Result<Self, HttpError> {
        let _ = response.set_cookie(&SetCookie::new("session", "refused"));
        Err(HttpError::new(StatusCode::FORBIDDEN, "Forbidden"))
    }
}

fn cookies(response: &thermite::TestResponse) -> Vec<&str> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect()
}

#[tokio::test]
async fn adds_the_headers_cookies_and_status_a_handler_sets() -> TestResult {
    async fn login(response: ResponseParts) -> Result<Json<bool>, thermite::Error> {
        response.set_cookie(&SetCookie::new("session", "a b;c"))?;
        response.insert_header("X-Custom", "1")?;
        response.set_status(StatusCode::ACCEPTED);
        Ok(Json(true))
    }
    let client =
        TestClient::start(App::new().post("/login", login.status(StatusCode::CREATED))?).await?;

    let response = client.post("/login").send().await?;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()["x-custom"], "1");
    assert_eq!(
        cookies(&response),
        ["session=\"a b\\073c\"; HttpOnly; Path=/; SameSite=lax; Secure"]
    );
    assert_eq!(response.text()?, "true");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_dependency_and_the_handler_share_the_parts_of_one_request() -> TestResult {
    async fn read(_: Depends<Session>, response: ResponseParts) -> &'static str {
        let _ = response.delete_cookie(&SetCookie::new("old", ""));
        "read"
    }
    let client = TestClient::start(
        App::new()
            .get("/read", read)?
            .get("/guarded", (|| async { "guarded" }).dependency::<Session>())?,
    )
    .await?;

    let read = client.get("/read").send().await?;
    let again = client.get("/read").send().await?;
    let guarded = client.get("/guarded").send().await?;

    let read_cookies = cookies(&read);
    assert_eq!(read_cookies.len(), 2);
    assert_eq!(
        read_cookies[0],
        "session=renewed; HttpOnly; Path=/; SameSite=lax; Secure"
    );
    assert!(read_cookies[1].starts_with("old=\"\"; expires="));
    assert!(read_cookies[1].ends_with(" GMT; HttpOnly; Max-Age=0; Path=/; SameSite=lax; Secure"));
    assert_eq!(cookies(&again).len(), 2);
    assert_eq!(
        cookies(&guarded),
        ["session=renewed; HttpOnly; Path=/; SameSite=lax; Secure"]
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn nothing_is_added_when_the_handler_fails_or_a_dependency_refuses() -> TestResult {
    async fn failing(response: ResponseParts) -> Result<&'static str, HttpError> {
        let _ = response.set_cookie(&SetCookie::new("x", "1"));
        response.set_status(StatusCode::ACCEPTED);
        Err(HttpError::new(StatusCode::NOT_FOUND, "Not Found"))
    }
    async fn unauthorized(response: ResponseParts) -> Result<&'static str, StatusCode> {
        let _ = response.set_cookie(&SetCookie::new("x", "1"));
        Err(StatusCode::UNAUTHORIZED)
    }
    async fn refused(_: Depends<Refused>, _: ResponseParts) -> &'static str {
        "unreachable"
    }
    let client = TestClient::start(
        App::new()
            .get("/failing", failing)?
            .get("/unauthorized", unauthorized)?
            .get("/refused", refused)?,
    )
    .await?;

    let failing = client.get("/failing").send().await?;
    let refused = client.get("/refused").send().await?;
    let unauthorized = client.get("/unauthorized").send().await?;

    assert_eq!(failing.status(), StatusCode::NOT_FOUND);
    assert_eq!(cookies(&failing).len(), 0);
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(cookies(&unauthorized).len(), 0);
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(cookies(&refused).len(), 0);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_response_with_its_own_status_keeps_it_but_gets_the_headers() -> TestResult {
    async fn logout(response: ResponseParts) -> Redirect {
        let _ = response.delete_cookie(&SetCookie::new("session", ""));
        response.set_status(StatusCode::OK);
        Redirect::to("/login")
    }
    async fn paired(response: ResponseParts) -> (StatusCode, &'static str) {
        response.set_status(StatusCode::OK);
        (StatusCode::CREATED, "made")
    }
    let client =
        TestClient::start(App::new().get("/logout", logout)?.post("/paired", paired)?).await?;

    let logout = client.get("/logout").follow_redirects(false).send().await?;
    let paired = client.post("/paired").send().await?;

    assert_eq!(logout.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(logout.headers()[LOCATION], "/login");
    assert_eq!(cookies(&logout).len(), 1);
    assert_eq!(paired.status(), StatusCode::CREATED);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_status_without_a_body_sends_none() -> TestResult {
    async fn deleted(response: ResponseParts) -> Json<bool> {
        response.set_status(StatusCode::NO_CONTENT);
        Json(true)
    }
    let client = TestClient::start(App::new().delete("/items", deleted)?).await?;

    let response = client.delete("/items").send().await?;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.body().is_empty());
    client.stop().await;
    Ok(())
}
