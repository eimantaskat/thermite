use thermite::IntoResponse;

#[derive(Debug, IntoResponse)]
#[response(status = 404)]
struct Missing;

#[derive(Debug, thiserror::Error, IntoResponse)]
#[error("borrowed")]
#[response(status = 400)]
struct Borrowed<'text>(&'text str);

fn main() {
    let text = String::from("short-lived");
    let _ = Borrowed(&text).into_response();
}
