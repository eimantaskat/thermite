// written as async fns, as a dependency that reads a database would be
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::error::Error;
use std::mem;
use std::sync::Arc;

use serde::Deserialize;
use thermite::{
    App, Closes, Dependency, Depends, HttpError, Json, Model, Outcome, RouteError, Server, State,
    StatusCode, get, post, routes,
};
use tokio::sync::Mutex;
// ANCHOR_END: imports

// ANCHOR: database
// stands in for a database, holding the names committed so far
#[derive(Default)]
struct Database {
    items: Mutex<Vec<String>>,
}
// ANCHOR_END: database

// ANCHOR: transaction
#[derive(Clone)]
struct Transaction {
    database: Arc<Database>,
    pending: Arc<Mutex<Vec<String>>>,
}

impl Transaction {
    async fn insert(&self, name: String) {
        self.pending.lock().await.push(name);
    }
}

impl Dependency for Transaction {
    type Needs = State<Database>;
    type Rejection = HttpError;

    const CLOSES: Closes = Closes::BeforeResponse;

    async fn resolve(State(database): State<Database>) -> Result<Self, HttpError> {
        Ok(Self {
            database,
            pending: Arc::default(),
        })
    }

    async fn close(self, outcome: Outcome) -> Result<(), HttpError> {
        let pending = mem::take(&mut *self.pending.lock().await);
        if outcome == Outcome::Failed {
            return Ok(());
        }
        let mut items = self.database.items.lock().await;
        if let Some(taken) = pending.iter().find(|name| items.contains(name)) {
            return Err(HttpError::new(
                StatusCode::CONFLICT,
                format!("{taken} already exists"),
            ));
        }
        items.extend(pending);
        Ok(())
    }
}
// ANCHOR_END: transaction

// ANCHOR: routes
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct NewItems {
    names: Vec<String>,
}

#[post("/items")]
async fn create_items(
    Depends(transaction): Depends<Transaction>,
    Json(new_items): Json<NewItems>,
) -> Result<&'static str, HttpError> {
    for name in new_items.names {
        if name.is_empty() {
            return Err(HttpError::new(
                StatusCode::BAD_REQUEST,
                "a name can't be empty",
            ));
        }
        transaction.insert(name).await;
    }
    Ok("created")
}

#[get("/items")]
async fn read_items(State(database): State<Database>) -> Json<Vec<String>> {
    Json(database.items.lock().await.clone())
}
// ANCHOR_END: routes

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new()
        .state(Database::default())
        .routes(routes![create_items, read_items])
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
    use serde_json::json;
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn a_failed_request_commits_nothing() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let created = client
            .post("/items")
            .json(&json!({"names": ["bolt", "nut"]}))
            .send()
            .await?;
        let refused = client
            .post("/items")
            .json(&json!({"names": ["washer", ""]}))
            .send()
            .await?;
        let items = client.get("/items").send().await?;

        assert_eq!(created.text()?, "created");
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(items.text()?, r#"["bolt","nut"]"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn a_failed_commit_answers_in_place_of_the_handler() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        client
            .post("/items")
            .json(&json!({"names": ["bolt"]}))
            .send()
            .await?;
        let again = client
            .post("/items")
            .json(&json!({"names": ["nut", "bolt"]}))
            .send()
            .await?;
        let refused = client
            .post("/items")
            .json(&json!({"names": ["washer", ""]}))
            .send()
            .await?;
        let items = client.get("/items").send().await?;

        assert_eq!(again.status(), StatusCode::CONFLICT);
        assert_eq!(again.text()?, r#"{"detail":"bolt already exists"}"#);
        assert_eq!(refused.text()?, r#"{"detail":"a name can't be empty"}"#);
        assert_eq!(items.text()?, r#"["bolt"]"#);
        client.stop().await;
        Ok(())
    }
}
