use serde::Deserialize;
use thermite::Model;
use time::Date;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Holiday {
    day: Date,
}

fn main() {}
