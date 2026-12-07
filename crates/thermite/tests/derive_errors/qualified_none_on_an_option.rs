use thermite::Model;

#[derive(Model)]
#[model(unknown_fields = "ignore")]
struct Filter {
    #[model(default = Option::<i64>::None)]
    limit: Option<i64>,
}

fn main() {}
