// ANCHOR: lib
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

use thermite::{App, RouteError, SecurityHeadersMiddleware};

use crate::database::Database;
pub use crate::settings::{Settings, SettingsError};

// ANCHOR: app
pub fn app(settings: Settings) -> Result<App, RouteError> {
    App::new()
        .title("Full app")
        .middleware(settings.allowed_hosts.clone())
        .middleware(SecurityHeadersMiddleware::new())
        .state(settings)
        .resource::<Database>()
        .include_router(auth::router())?
        .include_router(users::router())?
        .include_router(items::router())?
        .include_router(utils::router())
}
// ANCHOR_END: app
// ANCHOR_END: lib
