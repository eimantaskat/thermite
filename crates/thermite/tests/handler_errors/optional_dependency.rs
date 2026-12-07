use std::convert::Infallible;

use thermite::{App, Dependency, Depends};

#[derive(Clone)]
struct Session;

impl Dependency for Session {
    type Needs = ();
    type Rejection = Infallible;

    async fn resolve((): ()) -> Result<Self, Infallible> {
        Ok(Self)
    }
}

async fn read_items(_: Option<Depends<Session>>) {}

fn main() {
    let _ = App::new().get("/items", read_items);
}
