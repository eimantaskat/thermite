use serde::Deserialize;
use thermite::Model;
use time::OffsetDateTime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Booking {
    starts: OffsetDateTime,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Reminder {
    at: Option<time::OffsetDateTime>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Snooze {
    #[serde(default)]
    until: Option<OffsetDateTime>,
}

fn main() {}
