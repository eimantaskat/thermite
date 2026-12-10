// ANCHOR: imports
use std::error::Error;

use serde::Deserialize;
use thermite::{
    App, Cookie, Form, HttpError, Model, Redirect, ResponseParts, RouteError, Server, SetCookie,
    StatusCode, get, post, routes,
};
// ANCHOR_END: imports

// ANCHOR: app
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session: String,
}

#[post("/login")]
async fn login(Form(login): Form<Login>, response: ResponseParts) -> Result<Redirect, HttpError> {
    let cookie = SetCookie::new("session", login.username);
    response
        .set_cookie(&cookie)
        .map_err(|_| HttpError::new(StatusCode::BAD_REQUEST, "Invalid username"))?;
    Ok(Redirect::to("/me").with_status(StatusCode::SEE_OTHER))
}

#[get("/me")]
async fn read_me(Cookie(session): Cookie<Session>) -> String {
    format!("Hello {}", session.session)
}

#[post("/logout")]
async fn logout(response: ResponseParts) -> Redirect {
    let _ = response.delete_cookie(&SetCookie::new("session", ""));
    Redirect::to("/").with_status(StatusCode::SEE_OTHER)
}

#[get("/")]
async fn main_page() -> &'static str {
    "Welcome"
}

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![login, read_me, logout, main_page])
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

    use super::*;

    #[tokio::test]
    async fn logs_in_and_out() -> Result<(), Box<dyn Error>> {
        TestClient::start(app()?)
            .await?
            .run(async |client| -> Result<(), Box<dyn Error>> {
                let me = client
                    .post("/login")
                    .form([("username", "alice")])
                    .send()
                    .await?;
                assert_eq!(me.text()?, "Hello alice");
                assert_eq!(client.cookie("session").as_deref(), Some("alice"));

                let welcome = client.post("/logout").send().await?;
                assert_eq!(welcome.text()?, "Welcome");
                assert_eq!(client.cookie("session"), None);
                Ok(())
            })
            .await
    }
}
// ANCHOR_END: test

// ANCHOR: settings
#[cfg(test)]
mod settings_tests {
    use thermite::TestClient;
    use thermite::http::header::LOCATION;

    use super::*;

    #[tokio::test]
    async fn redirects_after_login() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?)
            .await?
            .with_base_url("https://example.com");

        let response = client
            .post("/login")
            .form([("username", "alice")])
            .follow_redirects(false)
            .send()
            .await?;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[LOCATION], "/me");
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: settings

// ANCHOR: history
#[cfg(test)]
mod history_tests {
    use thermite::{TestClient, TestCookie};

    use super::*;

    #[tokio::test]
    async fn follows_the_login_redirect() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?.with_max_redirects(5)?;

        let me = client
            .post("/login")
            .form([("username", "alice")])
            .send()
            .await?;

        assert_eq!(me.url(), "https://testserver/me");
        assert_eq!(me.history().len(), 1);
        assert_eq!(me.history()[0].status(), StatusCode::SEE_OTHER);
        assert_eq!(me.history()[0].url(), "https://testserver/login");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn sends_a_session_set_by_the_test() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?.follow_redirects(false);
        client.set_cookie(TestCookie::new("session", "bob").path("/me"))?;

        let me = client.get("/me").send().await?;
        let logout = client.post("/logout").send().await?;

        assert_eq!(me.text()?, "Hello bob");
        assert_eq!(logout.status(), StatusCode::SEE_OTHER);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: history
