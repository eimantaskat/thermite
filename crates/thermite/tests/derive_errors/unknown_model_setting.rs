use thermite::Model;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct Filter {
    #[model(optional)]
    limit: i64,
}

fn main() {}
