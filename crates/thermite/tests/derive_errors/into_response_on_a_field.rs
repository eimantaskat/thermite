use thermite::IntoResponse;

#[derive(Debug, thiserror::Error, IntoResponse)]
#[error("missing")]
#[response(status = 404)]
struct Missing {
    #[response(status = 410)]
    name: String,
}

fn main() {}
