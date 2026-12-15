use thermite::{Model, Patch};

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct ItemChange {
    description: Patch<String>,
}

fn main() {}
