use thermite::Model;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct Filter {
    #[model(pattern = "^[a-z]+$")]
    name: String,
}

fn main() {}
