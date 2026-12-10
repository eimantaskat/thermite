use thermite::IntoResponse;

#[derive(Debug, thiserror::Error, IntoResponse)]
enum ItemError {
    #[error("Item not found")]
    #[response(status = 404)]
    NotFound,
    #[error("taken")]
    Taken,
}

fn main() {}
