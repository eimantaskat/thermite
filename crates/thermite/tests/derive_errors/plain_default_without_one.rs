use serde::Deserialize;
use thermite::{Model, ToSchema};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Tag {
    label: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    #[model(default)]
    tag: Tag,
}

fn main() {
    let _ = Item::schema();
}
