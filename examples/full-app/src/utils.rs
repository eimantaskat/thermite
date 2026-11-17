use thermite::{Json, Router, State, get, routes};

use crate::database::Database;
use crate::error::AppError;

// answers only while the database does, so a load balancer can stop sending traffic otherwise
#[get("/health-check")]
async fn health_check(State(database): State<Database>) -> Result<Json<bool>, AppError> {
    sqlx::query("SELECT 1").execute(database.pool()).await?;
    Ok(Json(true))
}

pub fn router() -> Router {
    Router::new()
        .prefix("/utils")
        .tag("utils")
        .routes(routes![health_check])
}
