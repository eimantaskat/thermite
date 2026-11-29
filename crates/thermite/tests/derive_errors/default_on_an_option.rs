use thermite::Model;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct Filter {
    #[model(default = 20)]
    limit: Option<i64>,
}

fn main() {}
