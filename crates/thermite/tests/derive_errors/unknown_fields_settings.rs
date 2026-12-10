use serde::Deserialize;
use thermite::Model;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
#[model(unknown_fields = "ignore")]
struct Both {
    name: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "forbid")]
struct Forbidding {
    name: String,
}

fn main() {}
