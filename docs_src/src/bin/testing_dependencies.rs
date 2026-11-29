// written as async fns, as a dependency that reads a database would be
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::collections::HashMap;
use std::error::Error;

use serde::Deserialize;
use thermite::{
    App, Dependency, Depends, Header, HttpError, Model, RouteError, Server, State, StatusCode, get,
    routes,
};
// ANCHOR_END: imports

// ANCHOR: app
// stands in for a database of users, which a test would rather not reach
struct Users {
    by_token: HashMap<String, String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct TokenHeader {
    x_token: String,
}

#[derive(Clone)]
struct CurrentUser {
    name: String,
}

impl Dependency for CurrentUser {
    type Needs = (State<Users>, Header<TokenHeader>);
    type Rejection = HttpError;

    async fn resolve(
        (State(users), Header(header)): (State<Users>, Header<TokenHeader>),
    ) -> Result<Self, HttpError> {
        match users.by_token.get(&header.x_token) {
            Some(name) => Ok(Self { name: name.clone() }),
            None => Err(HttpError::new(
                StatusCode::UNAUTHORIZED,
                "Invalid X-Token header",
            )),
        }
    }
}

#[get("/users/me")]
async fn read_me(Depends(user): Depends<CurrentUser>) -> String {
    format!("hello {}", user.name)
}

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![read_me])
}
// ANCHOR_END: app

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let users = Users {
        by_token: HashMap::from([("coneofsilence".to_owned(), "alice".to_owned())]),
    };
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?.state(users)).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn greets_the_user_the_override_gives() -> Result<(), Box<dyn Error>> {
        let app = app()?.dependency_override(|| async {
            Ok(CurrentUser {
                name: "tester".to_owned(),
            })
        });
        let client = TestClient::start(app).await?;

        let response = client
            .get("/users/me")
            .header("x-token", "anything")
            .send()
            .await?;

        assert_eq!(response.text()?, "hello tester");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn answers_the_rejection_the_override_gives() -> Result<(), Box<dyn Error>> {
        let app = app()?.dependency_override(|| async {
            Err::<CurrentUser, _>(HttpError::new(StatusCode::UNAUTHORIZED, "Signed out"))
        });
        let client = TestClient::start(app).await?;

        let response = client
            .get("/users/me")
            .header("x-token", "anything")
            .send()
            .await?;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

#[cfg(test)]
mod shared_tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn greets_whoever_the_test_signs_in() -> Result<(), Box<dyn Error>> {
        // ANCHOR: shared
        let signed_in = Arc::new(Mutex::new("alice".to_owned()));
        let shared = Arc::clone(&signed_in);
        let app = app()?.dependency_override(move || {
            let signed_in = Arc::clone(&shared);
            async move {
                let name = signed_in
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                Ok(CurrentUser { name })
            }
        });
        let client = TestClient::start(app).await?;

        let alice = client
            .get("/users/me")
            .header("x-token", "a")
            .send()
            .await?;
        *signed_in.lock().unwrap_or_else(PoisonError::into_inner) = "bob".to_owned();
        let bob = client
            .get("/users/me")
            .header("x-token", "b")
            .send()
            .await?;
        // ANCHOR_END: shared

        assert_eq!(alice.text()?, "hello alice");
        assert_eq!(bob.text()?, "hello bob");
        client.stop().await;
        Ok(())
    }
}

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn still_validates_the_header_of_the_overridden_dependency() -> Result<(), Box<dyn Error>>
    {
        let app = app()?.dependency_override(|| async {
            Ok(CurrentUser {
                name: "tester".to_owned(),
            })
        });
        let client = TestClient::start(app).await?;

        let response = client.get("/users/me").send().await?;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            response.text()?,
            r#"{"detail":[{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null}]}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_real_dependency_refuses_an_unknown_token() -> Result<(), Box<dyn Error>> {
        let users = Users {
            by_token: HashMap::new(),
        };
        let client = TestClient::start(app()?.state(users)).await?;

        let response = client
            .get("/users/me")
            .header("x-token", "unknown")
            .send()
            .await?;

        assert_eq!(response.text()?, r#"{"detail":"Invalid X-Token header"}"#);
        client.stop().await;
        Ok(())
    }
}
