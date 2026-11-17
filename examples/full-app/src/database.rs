use std::str::FromStr;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use thermite::{Resource, State};

use crate::settings::Settings;

const SCHEMA: &str = include_str!("../schema.sql");

pub struct Database(SqlitePool);

impl Database {
    pub fn pool(&self) -> &SqlitePool {
        &self.0
    }
}

impl Resource for Database {
    type Needs = State<Settings>;
    type Error = sqlx::Error;

    async fn start(State(settings): State<Settings>) -> Result<Self, sqlx::Error> {
        let options = SqliteConnectOptions::from_str(&settings.database_url)?
            .create_if_missing(true)
            .foreign_keys(true)
            // readers and a writer then work at once, where the default journal makes writes wait for reads
            .journal_mode(SqliteJournalMode::Wal);
        // an in-memory database is gone once its last connection closes, so none is closed for idling or age
        let pool = SqlitePoolOptions::new()
            .max_connections(settings.database_max_connections)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        Ok(Self(pool))
    }

    async fn stop(&self) {
        self.0.close().await;
    }
}
