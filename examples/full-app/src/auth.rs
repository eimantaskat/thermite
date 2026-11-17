use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use thermite::http::HeaderValue;
use thermite::http::header::WWW_AUTHENTICATE;
use thermite::{
    Dependency, Form, HttpError, Json, Model, Router, SecurityScheme, State, StatusCode, post,
    routes,
};

use crate::database::Database;
use crate::error::AppError;
use crate::message::Message;
use crate::password;
use crate::settings::Settings;
use crate::users::User;

// ANCHOR: current_user
#[derive(SecurityScheme)]
#[security(oauth2_password, token_url = "/login/access-token")]
pub struct Token(String);

#[derive(Clone)]
pub struct CurrentUser(pub User);

impl Dependency for CurrentUser {
    type Needs = (Token, State<Database>);
    type Rejection = AppError;

    async fn resolve(
        (Token(token), State(database)): (Token, State<Database>),
    ) -> Result<Self, AppError> {
        let user = sqlx::query_as(
            "SELECT users.id, users.email, users.full_name FROM sessions \
             JOIN users ON users.id = sessions.user_id \
             WHERE sessions.token = ? AND sessions.expires_at > unixepoch()",
        )
        .bind(token)
        .fetch_optional(database.pool())
        .await?;
        user.map(Self).ok_or_else(invalid_token)
    }
}

fn invalid_token() -> AppError {
    HttpError::new(StatusCode::UNAUTHORIZED, "Could not validate credentials")
        .with_header(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))
        .into()
}
// ANCHOR_END: current_user

#[derive(Deserialize, Model)]
struct Login {
    username: String,
    password: String,
}

#[derive(Serialize, Model)]
struct AccessToken {
    access_token: String,
    token_type: String,
}

#[derive(sqlx::FromRow)]
struct Credentials {
    id: i64,
    password_hash: String,
}

#[post("/login/access-token")]
async fn login(
    Form(login): Form<Login>,
    State(database): State<Database>,
    State(settings): State<Settings>,
) -> Result<Json<AccessToken>, AppError> {
    let credentials: Option<Credentials> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE email = ?")
            .bind(&login.username)
            .fetch_optional(database.pool())
            .await?;
    let Some(credentials) = credentials else {
        // as slow as a wrong password, so the answer's timing does not tell which emails exist
        password::hash(login.password).await?;
        return Err(AppError::bad_request("Incorrect email or password"));
    };
    if !password::verify(login.password, credentials.password_hash).await? {
        return Err(AppError::bad_request("Incorrect email or password"));
    }

    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    let token = URL_SAFE_NO_PAD.encode(bytes);
    // only logout deletes a session, so expired ones are swept here to keep the table from growing
    sqlx::query("DELETE FROM sessions WHERE expires_at <= unixepoch()")
        .execute(database.pool())
        .await?;
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at) VALUES (?, ?, unixepoch() + ?)")
        .bind(&token)
        .bind(credentials.id)
        .bind(i64::try_from(settings.token_lifetime.as_secs()).unwrap_or(i64::MAX))
        .execute(database.pool())
        .await?;
    Ok(Json(AccessToken {
        access_token: token,
        token_type: "bearer".to_owned(),
    }))
}

#[post("/logout")]
async fn logout(
    Token(token): Token,
    State(database): State<Database>,
) -> Result<Json<Message>, AppError> {
    let deleted = sqlx::query("DELETE FROM sessions WHERE token = ? AND expires_at > unixepoch()")
        .bind(token)
        .execute(database.pool())
        .await?;
    // a token that ends no session is refused, as every other route refuses it
    if deleted.rows_affected() == 0 {
        return Err(invalid_token());
    }
    Ok(Json(Message::new("Logged out")))
}

pub fn router() -> Router {
    Router::new().tag("login").routes(routes![login, logout])
}
