use thermite::{App, HttpError};

fn main() {
    let _ = App::new().exception_handler(|_, error: &HttpError| error.status());
}
