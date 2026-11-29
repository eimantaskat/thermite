use serde::{Deserialize, Serialize};
use thermite::{Depends, Json, Model, Path, Query, Router, State, delete, get, post, put, routes};

use crate::auth::CurrentUser;
use crate::database::Database;
use crate::error::AppError;
use crate::message::Message;

#[derive(Serialize, Model, sqlx::FromRow)]
#[model(unknown_fields = "ignore")]
struct Item {
    id: i64,
    owner_id: i64,
    title: String,
    description: Option<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemInput {
    title: String,
    description: Option<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    id: i64,
}

// SQLite reads a negative limit as no limit at all
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    #[model(default = 0, ge = 0)]
    skip: i64,
    #[model(default = 100, ge = 0)]
    limit: i64,
}

#[get("")]
async fn read_items(
    Depends(CurrentUser(user)): Depends<CurrentUser>,
    Query(paging): Query<Paging>,
    State(database): State<Database>,
) -> Result<Json<Vec<Item>>, AppError> {
    let items = sqlx::query_as(
        "SELECT id, owner_id, title, description FROM items WHERE owner_id = ? ORDER BY id LIMIT ? OFFSET ?"
    )
    .bind(user.id())
    .bind(paging.limit)
    .bind(paging.skip)
    .fetch_all(database.pool())
    .await?;
    Ok(Json(items))
}

#[post("")]
async fn create_item(
    Depends(CurrentUser(user)): Depends<CurrentUser>,
    Json(input): Json<ItemInput>,
    State(database): State<Database>,
) -> Result<Json<Item>, AppError> {
    let item = sqlx::query_as(
        "INSERT INTO items (owner_id, title, description) VALUES (?, ?, ?) RETURNING id, owner_id, title, description"
    )
    .bind(user.id())
    .bind(input.title)
    .bind(input.description)
    .fetch_one(database.pool())
    .await?;
    Ok(Json(item))
}

// ANCHOR: read_item
// another user's item answers 404 like a missing one, so ids do not reveal what others own
#[get("/{id}")]
async fn read_item(
    Depends(CurrentUser(user)): Depends<CurrentUser>,
    Path(ItemPath { id }): Path<ItemPath>,
    State(database): State<Database>,
) -> Result<Json<Item>, AppError> {
    let item = sqlx::query_as(
        "SELECT id, owner_id, title, description FROM items WHERE id = ? AND owner_id = ?",
    )
    .bind(id)
    .bind(user.id())
    .fetch_optional(database.pool())
    .await?;
    item.map(Json).ok_or_else(|| AppError::not_found("Item"))
}

// ANCHOR_END: read_item

#[put("/{id}")]
async fn update_item(
    Depends(CurrentUser(user)): Depends<CurrentUser>,
    Path(ItemPath { id }): Path<ItemPath>,
    Json(input): Json<ItemInput>,
    State(database): State<Database>,
) -> Result<Json<Item>, AppError> {
    let item = sqlx::query_as(
        "UPDATE items SET title = ?, description = ? WHERE id = ? AND owner_id = ? \
         RETURNING id, owner_id, title, description",
    )
    .bind(input.title)
    .bind(input.description)
    .bind(id)
    .bind(user.id())
    .fetch_optional(database.pool())
    .await?;
    item.map(Json).ok_or_else(|| AppError::not_found("Item"))
}

#[delete("/{id}")]
async fn delete_item(
    Depends(CurrentUser(user)): Depends<CurrentUser>,
    Path(ItemPath { id }): Path<ItemPath>,
    State(database): State<Database>,
) -> Result<Json<Message>, AppError> {
    let deleted = sqlx::query("DELETE FROM items WHERE id = ? AND owner_id = ?")
        .bind(id)
        .bind(user.id())
        .execute(database.pool())
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::not_found("Item"));
    }
    Ok(Json(Message::new("Item deleted successfully")))
}

pub fn router() -> Router {
    Router::new().prefix("/items").tag("items").routes(routes![
        read_items,
        create_item,
        read_item,
        update_item,
        delete_item
    ])
}
