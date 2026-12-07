use std::convert::Infallible;

use serde::Deserialize;
use thermite::{Dependency, Model, Query};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
}

#[derive(Clone)]
struct Term;

impl Dependency for Term {
    type Needs = Option<Query<Search>>;
    type Rejection = Infallible;

    async fn resolve(_: Option<Query<Search>>) -> Result<Self, Infallible> {
        Ok(Self)
    }
}

fn main() {}
