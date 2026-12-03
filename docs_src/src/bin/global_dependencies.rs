// written as async fns, as a dependency that reads a database would be
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::error::Error;

use serde::{Deserialize, Serialize};
use thermite::{
    App, Dependency, Header, HttpError, Json, Model, RouteError, Server, StatusCode, get, routes,
};
// ANCHOR_END: imports

// the same dependencies as route_dependencies.rs
#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct TokenHeader {
    x_token: String,
}

#[derive(Clone)]
struct VerifiedToken;

impl Dependency for VerifiedToken {
    type Needs = Header<TokenHeader>;
    type Rejection = HttpError;

    async fn resolve(Header(header): Header<TokenHeader>) -> Result<Self, HttpError> {
        if header.x_token == "fake-super-secret-token" {
            Ok(Self)
        } else {
            Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "X-Token header invalid",
            ))
        }
    }
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct KeyHeader {
    x_key: String,
}

#[derive(Clone)]
struct VerifiedKey;

impl Dependency for VerifiedKey {
    type Needs = Header<KeyHeader>;
    type Rejection = HttpError;

    async fn resolve(Header(header): Header<KeyHeader>) -> Result<Self, HttpError> {
        if header.x_key == "fake-super-secret-key" {
            Ok(Self)
        } else {
            Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "X-Key header invalid",
            ))
        }
    }
}

// ANCHOR: app
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct User {
    username: String,
}

#[get("/users")]
async fn read_users() -> Json<Vec<User>> {
    Json(vec![
        User {
            username: "Rick".to_owned(),
        },
        User {
            username: "Morty".to_owned(),
        },
    ])
}

fn app() -> Result<App, RouteError> {
    App::new()
        .dependency::<VerifiedToken>()
        .dependency::<VerifiedKey>()
        .routes(routes![read_users])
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
    async fn every_route_checks_the_token_and_the_key() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let signed = client
            .get("/users")
            .header("x-token", "fake-super-secret-token")
            .header("x-key", "fake-super-secret-key")
            .send()
            .await?;
        let wrong_key = client
            .get("/users")
            .header("x-token", "fake-super-secret-token")
            .header("x-key", "guess")
            .send()
            .await?;

        assert_eq!(
            signed.text()?,
            r#"[{"username":"Rick"},{"username":"Morty"}]"#
        );
        assert_eq!(wrong_key.status(), StatusCode::BAD_REQUEST);
        assert_eq!(wrong_key.text()?, r#"{"detail":"X-Key header invalid"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use thermite::{DocsPaths, ServerError, TestClient};

    use super::*;

    #[tokio::test]
    async fn the_docs_need_no_token() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new().swagger_ui("/docs"))).await?;

        let docs = client.get("/docs").send().await?;

        assert_eq!(docs.status(), StatusCode::OK);
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_app_dependency_after_the_routes_stops_the_app_starting()
    -> Result<(), Box<dyn Error>> {
        let late = App::new()
            .routes(routes![read_users])?
            .dependency::<VerifiedToken>();

        let refused = TestClient::start(late).await;

        let Some(ServerError::Startup(error)) = refused.err() else {
            return Err("the app started".into());
        };
        assert_eq!(
            error.to_string(),
            "the app dependency global_dependencies::VerifiedToken is added after GET /users, which doesn't run it; add app dependencies before the routes"
        );
        Ok(())
    }
}
