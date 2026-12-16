use serde::Deserialize;
use thermite::Model;
use time::OffsetDateTime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Booking {
    starts: OffsetDateTime,
}

fn main() {}
