use serde::Deserialize;
use thermite::{App, Field, Model, Query, Schema, UnknownFields};

#[derive(Deserialize)]
#[allow(dead_code, reason = "only whether the route is added matters")]
struct Search {
    q: String,
}

impl Model for Search {
    fn fields() -> Vec<Field> {
        vec![Field::new("q", Schema::string().pattern("^[a-z]+$"))]
    }

    fn unknown_fields() -> UnknownFields {
        UnknownFields::Ignore
    }
}

#[derive(Deserialize)]
#[allow(dead_code, reason = "only whether the route is added matters")]
struct Login {
    grant_type: String,
}

impl Model for Login {
    fn fields() -> Vec<Field> {
        vec![Field::new("grant_type", Schema::string().exact("password"))]
    }

    fn unknown_fields() -> UnknownFields {
        UnknownFields::Ignore
    }
}

#[cfg(not(feature = "regex"))]
#[test]
fn refuses_a_route_with_a_pattern_without_the_regex_feature() {
    use thermite::{ParameterLocation, RouteError, SchemaLocation};

    let added = App::new().get("/search", |_: Query<Search>| async { "" });

    assert_eq!(
        added.err(),
        Some(RouteError::InvalidConstraint {
            path: "/search".to_owned(),
            location: SchemaLocation::Parameter(ParameterLocation::Query),
            reason: "`pattern` of `q` needs the `regex` feature".to_owned()
        })
    );
}

#[cfg(feature = "regex")]
#[test]
fn adds_a_route_with_a_pattern_with_the_regex_feature() {
    let added = App::new().get("/search", |_: Query<Search>| async { "" });

    assert!(added.is_ok());
}

#[test]
fn adds_a_route_with_an_exact_string_with_or_without_the_regex_feature() {
    let added = App::new().get("/login", |_: Query<Login>| async { "" });

    assert!(added.is_ok());
}
