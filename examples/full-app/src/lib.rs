#![forbid(unsafe_code)]

mod auth;
mod database;
mod error;
mod items;
mod message;
mod password;
mod settings;
mod users;
mod utils;

use thermite::{App, RouteError};

use crate::database::Database;
pub use crate::settings::{Settings, SettingsError};

pub fn app(settings: Settings) -> Result<App, RouteError> {
    App::new()
        .title("Full app")
        .state(settings)
        .resource::<Database>()
        .include_router(auth::router())?
        .include_router(users::router())?
        .include_router(items::router())?
        .include_router(utils::router())
}
