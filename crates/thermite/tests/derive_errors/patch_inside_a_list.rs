use thermite::{Model, Patch};

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct ItemChange {
    tags: Vec<Patch<String>>,
}

fn main() {}
