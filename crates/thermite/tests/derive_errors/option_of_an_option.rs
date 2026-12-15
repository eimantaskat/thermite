use thermite::Model;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct ItemChange {
    description: Option<Option<String>>,
}

fn main() {}
