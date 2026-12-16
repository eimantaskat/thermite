use serde::Deserialize;
use thermite::{Model, Patch};
use time::OffsetDateTime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ReminderChange {
    #[serde(default)]
    at: Patch<OffsetDateTime>,
}

fn main() {}
