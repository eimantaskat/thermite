// written as async fns, as a dependency that reads a database would be
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::error::Error;

use serde::Serialize;
use thermite::http::HeaderValue;
use thermite::http::header::WWW_AUTHENTICATE;
use thermite::{
    App, Dependency, Depends, Form, HttpError, Json, Model, OAuth2PasswordRequestForm, RouteError,
    SecurityScheme, SecurityScopes, Server, StatusCode, get, post, routes,
};
// ANCHOR_END: imports

// ANCHOR: scheme
#[derive(SecurityScheme)]
#[security(
    oauth2_password,
    token_url = "token",
    scopes(
        "me" = "Read information about the current user.",
        "items" = "Read items."
    )
)]
struct Token(String);
// ANCHOR_END: scheme

struct StoredUser {
    username: &'static str,
    full_name: &'static str,
    password: &'static str,
}

static USERS: [StoredUser; 1] = [StoredUser {
    username: "johndoe",
    full_name: "John Doe",
    password: "secret",
}];

fn find_user(username: &str) -> Option<&'static StoredUser> {
    USERS.iter().find(|user| user.username == username)
}

// ANCHOR: login
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct AccessToken {
    access_token: String,
    token_type: String,
}

// the token is the username and the scopes it grants, `johndoe:me,items`; a real app signs it
#[post("/token")]
async fn login(
    Form(form): Form<OAuth2PasswordRequestForm>,
) -> Result<Json<AccessToken>, HttpError> {
    match find_user(&form.username) {
        Some(user) if user.password == form.password => Ok(Json(AccessToken {
            access_token: format!("{}:{}", user.username, form.scopes.join(",")),
            token_type: "bearer".to_owned(),
        })),
        _ => Err(HttpError::new(
            StatusCode::BAD_REQUEST,
            "Incorrect username or password",
        )),
    }
}
// ANCHOR_END: login

// ANCHOR: current_user
#[derive(Clone, Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct User {
    username: String,
    full_name: String,
}

#[derive(Clone)]
struct CurrentUser(User);

impl Dependency for CurrentUser {
    type Needs = (SecurityScopes, Token);
    type Rejection = HttpError;

    async fn resolve((required, Token(token)): (SecurityScopes, Token)) -> Result<Self, HttpError> {
        let challenge = if required.scopes().is_empty() {
            HeaderValue::from_static("Bearer")
        } else {
            let challenge = format!("Bearer scope=\"{}\"", required.scope_string());
            HeaderValue::try_from(challenge).unwrap_or(HeaderValue::from_static("Bearer"))
        };
        let refuse = |detail: &str| {
            HttpError::new(StatusCode::UNAUTHORIZED, detail)
                .with_header(WWW_AUTHENTICATE, challenge.clone())
        };
        let (username, granted) = token.split_once(':').unwrap_or((&token, ""));
        let Some(stored) = find_user(username) else {
            return Err(refuse("Could not validate credentials"));
        };
        let granted: Vec<&str> = granted.split(',').collect();
        if required
            .scopes()
            .iter()
            .any(|scope| !granted.contains(&scope.as_str()))
        {
            return Err(refuse("Not enough permissions"));
        }
        Ok(Self(User {
            username: stored.username.to_owned(),
            full_name: stored.full_name.to_owned(),
        }))
    }
}
// ANCHOR_END: current_user

// ANCHOR: routes
#[get("/users/me", scopes("me"))]
async fn read_me(Depends(CurrentUser(user)): Depends<CurrentUser>) -> Json<User> {
    Json(user)
}

#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Item {
    item_id: String,
    owner: String,
}

#[get("/users/me/items", scopes("items", "me"))]
async fn read_own_items(Depends(CurrentUser(user)): Depends<CurrentUser>) -> Json<Vec<Item>> {
    Json(vec![Item {
        item_id: "Foo".to_owned(),
        owner: user.username,
    }])
}

#[get("/status")]
async fn read_system_status(_: Depends<CurrentUser>) -> &'static str {
    "ok"
}
// ANCHOR_END: routes

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new().routes(routes![login, read_me, read_own_items, read_system_status])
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
    use thermite::http::header::AUTHORIZATION;

    use super::*;

    #[tokio::test]
    async fn a_token_reads_only_what_its_scopes_allow() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let token = client
            .post("/token")
            .form([
                ("username", "johndoe"),
                ("password", "secret"),
                ("scope", "me"),
            ])
            .send()
            .await?;
        let me = client
            .get("/users/me")
            .header(AUTHORIZATION, "Bearer johndoe:me")
            .send()
            .await?;
        let items = client
            .get("/users/me/items")
            .header(AUTHORIZATION, "Bearer johndoe:me")
            .send()
            .await?;

        assert_eq!(
            token.text()?,
            r#"{"access_token":"johndoe:me","token_type":"bearer"}"#
        );
        assert_eq!(
            me.text()?,
            r#"{"username":"johndoe","full_name":"John Doe"}"#
        );
        assert_eq!(items.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            items.headers()[WWW_AUTHENTICATE],
            r#"Bearer scope="items me""#
        );
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers and parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use thermite::http::header::AUTHORIZATION;
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn answers_as_the_page_shows() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let items = client
            .get("/users/me/items")
            .header(AUTHORIZATION, "Bearer johndoe:items,me")
            .send()
            .await?;
        let refused = client
            .get("/users/me/items")
            .header(AUTHORIZATION, "Bearer johndoe:me")
            .send()
            .await?;
        let status = client
            .get("/status")
            .header(AUTHORIZATION, "Bearer johndoe:")
            .send()
            .await?;
        let nobody = client
            .get("/status")
            .header(AUTHORIZATION, "Bearer nobody:")
            .send()
            .await?;

        assert_eq!(items.text()?, r#"[{"item_id":"Foo","owner":"johndoe"}]"#);
        assert_eq!(refused.text()?, r#"{"detail":"Not enough permissions"}"#);
        assert_eq!(status.text()?, "ok");
        assert_eq!(nobody.headers()[WWW_AUTHENTICATE], "Bearer");
        assert_eq!(
            nobody.text()?,
            r#"{"detail":"Could not validate credentials"}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_list_the_scopes() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let document: Value = client.get("/openapi.json").send().await?.json()?;
        client.stop().await;

        assert_eq!(
            document["components"]["securitySchemes"]["OAuth2PasswordBearer"].to_string(),
            r#"{"type":"oauth2","flows":{"password":{"scopes":{"me":"Read information about the current user.","items":"Read items."},"tokenUrl":"token"}}}"#
        );
        let security = |path: &str| document["paths"][path]["get"]["security"].to_string();
        assert_eq!(
            security("/users/me"),
            r#"[{"OAuth2PasswordBearer":["me"]}]"#
        );
        assert_eq!(
            security("/users/me/items"),
            r#"[{"OAuth2PasswordBearer":["items","me"]}]"#
        );
        assert_eq!(security("/status"), r#"[{"OAuth2PasswordBearer":[]}]"#);
        Ok(())
    }
}
