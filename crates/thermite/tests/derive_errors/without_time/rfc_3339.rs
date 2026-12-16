use serde::Deserialize;
use thermite::Model;
use time::OffsetDateTime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Booking {
    #[serde(with = "time::serde::rfc3339")]
    starts: OffsetDateTime,
}

fn main() {}
