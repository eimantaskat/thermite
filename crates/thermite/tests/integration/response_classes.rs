// a dependency is written the way users write one, as an async fn that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::fs;
use std::future::{Future, ready};
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::json;
use thermite::http::header::{
    CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use thermite::{
    App, Arguments, Closes, Dependency, FileError, FileResponse, FromRequest, HttpError,
    IntoResponse, Model, NotLocal, Outcome, Query, Redirect, Request, RequestInfo, StatusCode,
    TestClient, Value,
};
use thermite::{Handler, Html, PlainText};

use crate::support::{TestResult, with_docs};

struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn new(name: &str, contents: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!(
            "thermite-response-classes-{}-{name}",
            std::process::id()
        ));
        fs::write(&path, contents)?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[tokio::test]
async fn sends_html_and_text_and_lists_their_media_types_in_the_docs() -> TestResult {
    let app = App::new()
        .get("/html", || async { Html("<p>hi</p>") })?
        .post(
            "/text",
            (|| async { PlainText(String::from("made")) }).status(StatusCode::CREATED),
        )?;
    let client = TestClient::start(with_docs(app)).await?;

    let html = client.get("/html").send().await?;
    let text = client.post("/text").send().await?;

    assert_eq!(html.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(html.text()?, "<p>hi</p>");
    assert_eq!(text.status(), StatusCode::CREATED);
    assert_eq!(text.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    #[cfg(feature = "openapi")]
    {
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;
        assert_eq!(
            openapi["paths"]["/html"]["get"]["responses"],
            json!({
                "200": {
                    "description": "Successful Response",
                    "content": {"text/html": {"schema": {"type": "string"}}}
                }
            })
        );
        assert_eq!(
            openapi["paths"]["/text"]["post"]["responses"]["201"]["content"],
            json!({"text/plain": {"schema": {"type": "string"}}})
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn redirects_with_the_location_encoded_as_starlette_does() -> TestResult {
    let app = App::new()
        .get("/redirect", || async { Redirect::to("/a path?x=1 2&y=é") })?
        .post("/posted", || async {
            Redirect::to("/done").with_status(StatusCode::SEE_OTHER)
        })?;
    let client = TestClient::start(with_docs(app)).await?;

    let redirect = client
        .get("/redirect")
        .follow_redirects(false)
        .send()
        .await?;
    let posted = client
        .post("/posted")
        .follow_redirects(false)
        .send()
        .await?;
    assert_eq!(redirect.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(redirect.headers()[LOCATION], "/a%20path?x=1%202&y=%C3%A9");
    assert_eq!(redirect.headers()[CONTENT_LENGTH], "0");
    assert!(redirect.headers().get(CONTENT_TYPE).is_none());
    assert_eq!(posted.status(), StatusCode::SEE_OTHER);
    #[cfg(feature = "openapi")]
    {
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;
        assert_eq!(
            openapi["paths"]["/redirect"]["get"]["responses"]["200"]["content"],
            json!({"application/json": {"schema": {}}})
        );
    }
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Next {
    next: String,
}

#[tokio::test]
async fn redirects_to_a_next_target_only_once_decoded_it_is_a_path_on_this_site() -> TestResult {
    let app = App::new().get("/login", |Query(Next { next }): Query<Next>| async move {
        Redirect::try_to_local(next)
            .map_err(|error| HttpError::new(StatusCode::BAD_REQUEST, error.to_string()))
    })?;
    let client = TestClient::start(app).await?;

    for (next, answer) in [
        ("/account%3Ftab%3Dkeys", Ok("/account?tab=keys")),
        ("/a%20b", Ok("/a%20b")),
        ("/%252F%252Fevil.example", Ok("/%2F%2Fevil.example")),
        ("%2F%2Fevil.example", Err(NotLocal::AnotherHost)),
        ("/%5Cevil.example", Err(NotLocal::AnotherHost)),
        ("/%09/evil.example", Err(NotLocal::ControlCharacter)),
        ("/%0A/evil.example", Err(NotLocal::ControlCharacter)),
        ("https%3A%2F%2Fevil.example", Err(NotLocal::NotAPath)),
        ("+/evil.example", Err(NotLocal::NotAPath)),
    ] {
        let response = client
            .get(format!("/login?next={next}"))
            .follow_redirects(false)
            .send()
            .await?;

        match answer {
            Ok(location) => {
                assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT, "{next}");
                assert_eq!(response.headers()[LOCATION], location, "{next}");
            }
            Err(error) => {
                assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{next}");
                assert!(response.headers().get(LOCATION).is_none(), "{next}");
                assert_eq!(
                    response.json::<Value>()?,
                    json!({"detail": error.to_string()}),
                    "{next}"
                );
            }
        }
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn sends_a_file_whole_in_a_range_or_as_headers_for_head() -> TestResult {
    let file = TemporaryFile::new("notes.txt", "0123456789")?;
    let path = file.0.clone();
    let app = App::new().get("/file", move || {
        let path = path.clone();
        async move { FileResponse::new(path).filename("notes.txt") }
    })?;
    let client = TestClient::start(app).await?;

    let whole = client.get("/file").send().await?;
    let range = client
        .get("/file")
        .header(RANGE, "bytes=2-4")
        .send()
        .await?;
    let head = client.head("/file").send().await?;

    assert_eq!(whole.status(), StatusCode::OK);
    assert_eq!(whole.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    assert_eq!(
        whole.headers()[CONTENT_DISPOSITION],
        "attachment; filename=\"notes.txt\""
    );
    assert_eq!(whole.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(whole.text()?, "0123456789");
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(range.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(range.text()?, "234");
    assert_eq!(head.headers()[CONTENT_LENGTH], "10");
    assert!(head.body().is_empty());
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_pair_or_with_status_gives_the_file_its_status() -> TestResult {
    let file = TemporaryFile::new("404.html", "<p>gone</p>")?;
    let (paired, chained) = (file.0.clone(), file.0.clone());
    let app = App::new()
        .get("/paired", move || {
            let path = paired.clone();
            async move { (StatusCode::NOT_FOUND, FileResponse::new(path)) }
        })?
        .post("/chained", move || {
            let path = chained.clone();
            async move { FileResponse::new(path).with_status(StatusCode::CREATED) }
        })?;
    let client = TestClient::start(app).await?;

    let paired = client.get("/paired").send().await?;
    let chained = client.post("/chained").send().await?;

    assert_eq!(paired.status(), StatusCode::NOT_FOUND);
    assert_eq!(paired.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(paired.text()?, "<p>gone</p>");
    assert_eq!(chained.status(), StatusCode::CREATED);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_missing_file_answers_a_500_an_exception_handler_can_replace() -> TestResult {
    let missing = std::env::temp_dir().join("thermite-response-classes-nothing-here");
    let found = |path: PathBuf| {
        move || {
            let path = path.clone();
            async move { Ok::<_, HttpError>(FileResponse::new(path)) }
        }
    };
    let plain = TestClient::start(App::new().get("/file", found(missing.clone()))?).await?;
    let handled = TestClient::start(
        App::new()
            .get("/file", found(missing))?
            .exception_handler(|_: &RequestInfo, _: &FileError| StatusCode::NOT_FOUND),
    )
    .await?;

    let unhandled = plain.get("/file").send().await?;
    let replaced = handled.get("/file").send().await?;

    assert_eq!(unhandled.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(unhandled.text()?, "Internal Server Error");
    assert_eq!(replaced.status(), StatusCode::NOT_FOUND);
    plain.stop().await;
    handled.stop().await;
    Ok(())
}

fn error_page() -> PathBuf {
    std::env::temp_dir().join(format!(
        "thermite-response-classes-{}-error-page.html",
        std::process::id()
    ))
}

// refused with an error page, a file only the request's own answer can send
struct SignedIn;

impl FromRequest for SignedIn {
    type Rejection = (StatusCode, FileResponse);

    fn from_request(
        _: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        ready(Err((
            StatusCode::UNAUTHORIZED,
            FileResponse::new(error_page()),
        )))
    }
}

#[derive(Clone)]
struct Member;

impl Dependency for Member {
    type Needs = ();
    type Rejection = (StatusCode, FileResponse);

    async fn resolve((): ()) -> Result<Self, Self::Rejection> {
        Err((StatusCode::FORBIDDEN, FileResponse::new(error_page())))
    }
}

// fails to close, as a commit can, with an error page in place of the handler's answer
#[derive(Clone)]
struct Commit;

impl Dependency for Commit {
    type Needs = ();
    type Rejection = (StatusCode, FileResponse);
    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve((): ()) -> Result<Self, Self::Rejection> {
        Ok(Self)
    }

    async fn close(self, _: Outcome) -> Result<(), Self::Rejection> {
        Err((StatusCode::CONFLICT, FileResponse::new(error_page())))
    }
}

#[tokio::test]
async fn an_exception_handler_or_a_rejection_sends_a_file_as_a_handler_does() -> TestResult {
    let _page = TemporaryFile::new("error-page.html", "<p>sorry</p>")?;
    let app = App::new()
        .get("/missing", || async {
            Err::<(), _>(HttpError::new(StatusCode::NOT_FOUND, "Not Found"))
        })?
        .get("/private", |_: SignedIn| async {})?
        .get("/members", (|| async {}).dependency::<Member>())?
        .get("/commit", (|| async { "saved" }).dependency::<Commit>())?
        .exception_handler(|_: &RequestInfo, error: &HttpError| {
            (error.status(), FileResponse::new(error_page()))
        });
    let client = TestClient::start(app).await?;

    let missing = client.get("/missing").send().await?;
    let ranged = client
        .get("/missing")
        .header(RANGE, "bytes=0-2")
        .send()
        .await?;
    let head = client.head("/missing").send().await?;
    let private = client.get("/private").send().await?;
    let members = client.get("/members").send().await?;
    let commit = client.get("/commit").send().await?;

    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(missing.text()?, "<p>sorry</p>");
    // only a 200 answers a range, so an error page is sent whole
    assert_eq!(ranged.status(), StatusCode::NOT_FOUND);
    assert_eq!(ranged.text()?, "<p>sorry</p>");
    assert_eq!(head.headers()[CONTENT_LENGTH], "12");
    assert!(head.body().is_empty());
    assert_eq!(private.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(private.text()?, "<p>sorry</p>");
    assert_eq!(members.status(), StatusCode::FORBIDDEN);
    assert_eq!(members.text()?, "<p>sorry</p>");
    assert_eq!(commit.status(), StatusCode::CONFLICT);
    assert_eq!(commit.text()?, "<p>sorry</p>");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_exception_handlers_missing_file_answers_500_without_going_back_to_the_handlers()
-> TestResult {
    let missing = std::env::temp_dir().join("thermite-response-classes-no-error-page");
    let app = App::new()
        .get("/missing", || async {
            Err::<(), _>(HttpError::new(StatusCode::NOT_FOUND, "Not Found"))
        })?
        .exception_handler(move |_: &RequestInfo, _: &HttpError| FileResponse::new(&missing))
        .exception_handler(|_: &RequestInfo, _: &FileError| StatusCode::GONE);
    let client = TestClient::start(app).await?;

    let response = client.get("/missing").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.text()?, "Internal Server Error");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_file_from_a_middleware_still_answers_500() -> TestResult {
    let page = TemporaryFile::new("middleware-page.html", "<p>sorry</p>")?;
    let path = page.0.clone();
    let app = App::new()
        .middleware(move |_: Request, _: thermite::Next| {
            let path = path.clone();
            async move { FileResponse::new(path).into_response() }
        })
        .get("/", || async {})?;
    let client = TestClient::start(app).await?;

    let response = client.get("/").send().await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    Ok(())
}
