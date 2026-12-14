// ANCHOR: imports
use std::error::Error;

use serde::Deserialize;
use thermite::{
    App, FileResponse, Html, Model, PlainText, Query, Redirect, RouteError, Server, StatusCode,
    get, post, routes,
};
// ANCHOR_END: imports

// ANCHOR: html
#[get("/items/")]
async fn read_items() -> Html<&'static str> {
    Html(
        "<html>
    <head>
        <title>Some HTML in here</title>
    </head>
    <body>
        <h1>Look ma! HTML!</h1>
    </body>
</html>",
    )
}
// ANCHOR_END: html

// ANCHOR: text
#[get("/")]
async fn main_page() -> PlainText<&'static str> {
    PlainText("Hello World")
}
// ANCHOR_END: text

// ANCHOR: redirect
#[get("/elsewhere")]
async fn redirect_elsewhere() -> Redirect {
    Redirect::to("https://example.com/")
}

#[post("/subscribe")]
async fn subscribe() -> Redirect {
    Redirect::to("/welcome").with_status(StatusCode::SEE_OTHER)
}
// ANCHOR_END: redirect

// ANCHOR: local_redirect
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct LoginQuery {
    next: Option<String>,
}

#[post("/login")]
async fn login(Query(LoginQuery { next }): Query<LoginQuery>) -> Redirect {
    next.and_then(|next| Redirect::try_to_local(next).ok())
        .unwrap_or_else(|| Redirect::to("/"))
        .with_status(StatusCode::SEE_OTHER)
}
// ANCHOR_END: local_redirect

// ANCHOR: file
#[get("/hello")]
async fn download() -> FileResponse {
    FileResponse::new("static/hello.txt").filename("hello.txt")
}
// ANCHOR_END: file

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new().routes(routes![
        read_items,
        main_page,
        redirect_elsewhere,
        subscribe,
        login,
        download
    ])
}
// ANCHOR_END: app

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::TestClient;
    use thermite::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, LOCATION};

    use super::*;

    #[tokio::test]
    async fn answers_with_each_class() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let html = client.get("/items/").send().await?;
        let elsewhere = client
            .get("/elsewhere")
            .follow_redirects(false)
            .send()
            .await?;
        let file = client.get("/hello").send().await?;

        assert_eq!(html.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(html.text()?.contains("<h1>Look ma! HTML!</h1>"));
        assert_eq!(elsewhere.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(elsewhere.headers()[LOCATION], "https://example.com/");
        assert_eq!(
            file.headers()[CONTENT_DISPOSITION],
            r#"attachment; filename="hello.txt""#
        );
        assert_eq!(file.text()?, "Hello from a file");
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers and parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::http::header::{CONTENT_TYPE, LOCATION};
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn sends_text_and_a_see_other() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let text = client.get("/").send().await?;
        let subscribed = client
            .post("/subscribe")
            .follow_redirects(false)
            .send()
            .await?;

        assert_eq!(text.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
        assert_eq!(text.text()?, "Hello World");
        assert_eq!(subscribed.status(), StatusCode::SEE_OTHER);
        assert_eq!(subscribed.headers()[LOCATION], "/welcome");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn sends_back_only_to_a_page_of_this_site() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        for (url, location) in [
            ("/login?next=/account%3Ftab%3Dkeys", "/account?tab=keys"),
            ("/login?next=//evil.example", "/"),
            ("/login?next=https://evil.example", "/"),
        ] {
            let response = client.post(url).follow_redirects(false).send().await?;

            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()[LOCATION], location);
        }
        let without = client.post("/login").follow_redirects(false).send().await?;
        assert_eq!(without.headers()[LOCATION], "/");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn documents_each_body_under_its_media_type() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            openapi["paths"]["/items/"]["get"]["responses"]["200"],
            json!({
                "description": "Successful Response",
                "content": {"text/html": {"schema": {"type": "string"}}}
            })
        );
        assert_eq!(
            openapi["paths"]["/"]["get"]["responses"]["200"]["content"],
            json!({"text/plain": {"schema": {"type": "string"}}})
        );
        assert_eq!(
            openapi["paths"]["/elsewhere"]["get"]["responses"]["200"]["content"],
            json!({"application/json": {"schema": {}}})
        );
        client.stop().await;
        Ok(())
    }
}
