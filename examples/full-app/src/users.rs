use serde::{Deserialize, Serialize};
use thermite::{Depends, Json, Model, Router, State, get, post, routes};

use crate::auth::CurrentUser;
use crate::database::Database;
use crate::error::AppError;
use crate::password;

const MINIMUM_PASSWORD_LENGTH: usize = 8;

#[derive(Clone, Serialize, Model, sqlx::FromRow)]
pub struct User {
    id: i64,
    email: String,
    full_name: String,
}

impl User {
    pub fn id(&self) -> i64 {
        self.id
    }
}

#[derive(Deserialize, Model)]
struct NewUser {
    email: String,
    password: String,
    full_name: String,
}

#[post("/signup")]
async fn signup(
    Json(new_user): Json<NewUser>,
    State(database): State<Database>,
) -> Result<Json<User>, AppError> {
    if new_user.password.chars().count() < MINIMUM_PASSWORD_LENGTH {
        return Err(AppError::bad_request(format!(
            "The password must be at least {MINIMUM_PASSWORD_LENGTH} characters long"
        )));
    }
    let password_hash = password::hash(new_user.password).await?;
    let inserted = sqlx::query_as(
        "INSERT INTO users (email, full_name, password_hash) VALUES (?, ?, ?) \
         RETURNING id, email, full_name",
    )
    .bind(new_user.email)
    .bind(new_user.full_name)
    .bind(password_hash)
    .fetch_one(database.pool())
    .await;
    match inserted {
        Ok(user) => Ok(Json(user)),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Err(
            AppError::bad_request("The user with this email already exists in the system"),
        ),
        Err(error) => Err(error.into()),
    }
}

#[get("/me")]
async fn read_me(Depends(CurrentUser(user)): Depends<CurrentUser>) -> Json<User> {
    Json(user)
}

pub fn router() -> Router {
    Router::new()
        .prefix("/users")
        .tag("users")
        .routes(routes![signup, read_me])
}
