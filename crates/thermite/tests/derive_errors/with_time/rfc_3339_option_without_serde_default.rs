use serde::Deserialize;
use thermite::Model;
use time::OffsetDateTime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Reminder {
    #[serde(with = "time::serde::rfc3339::option")]
    at: Option<OffsetDateTime>,
}

fn main() {}
