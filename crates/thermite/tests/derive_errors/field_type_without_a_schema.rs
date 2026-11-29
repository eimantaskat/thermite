use thermite::Model;

struct Color;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct Item {
    name: String,
    color: Color,
}

fn main() {}
