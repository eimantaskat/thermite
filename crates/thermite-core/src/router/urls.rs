use std::fmt::{self, Display};
use std::sync::Arc;

use super::path::{PathPattern, Segment};
use crate::connection::{Protocol, base_url_for};
use crate::parse::percent_encode;

// what a path segment may hold as it is, beside the unreserved characters, apart from `/`
const SEGMENT_SAFE: &str = "!$&'()*+,;=:@";

/// The paths of the app's named routes, which build the URL of a route from its name, like Starlette's `url_for`.
///
/// [`Router::urls`](crate::Router::urls) makes it once the routes are added. An app puts it in
/// each request's extensions, where a handler or middleware finds it.
///
/// ```
/// use http::Method;
/// use thermite_core::{
///     Arguments, Parameter, Request, Response, RouteDescription, Router, Schema,
/// };
///
/// let mut router = Router::new();
/// router.route(
///     RouteDescription::new(Method::GET, "/items/{item_id}")
///         .with_name("read_item")
///         .parameter(Parameter::path("item_id", Schema::integer())),
///     |_: Request, _: Arguments| async { Response::default() },
/// )?;
///
/// let urls = router.urls();
/// assert_eq!(urls.path_for("read_item", [("item_id", 5)])?, "/items/5");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct RouteUrls(Arc<[NamedPath]>);

#[derive(Debug)]
struct NamedPath {
    name: String,
    pattern: PathPattern,
    protocol: Protocol,
}

impl NamedPath {
    // the same parameter names, in any order, as Starlette asks; a pattern names each at most once
    fn takes(&self, given: &[(&str, String)]) -> bool {
        given.len() == self.pattern.parameter_names().count()
            && self
                .pattern
                .parameter_names()
                .all(|parameter| given.iter().any(|(name, _)| *name == parameter))
    }
}

impl RouteUrls {
    pub(crate) fn new<'route>(
        routes: impl IntoIterator<Item = (&'route str, &'route PathPattern, Protocol)>,
    ) -> Self {
        Self(
            routes
                .into_iter()
                .map(|(name, pattern, protocol)| NamedPath {
                    name: name.to_owned(),
                    pattern: pattern.clone(),
                    protocol,
                })
                .collect(),
        )
    }

    /// The path of the route named `name`, its `{parameters}` replaced by `parameters`, like Starlette's `url_path_for`.
    ///
    /// The first route added with that name and exactly those parameters counts. Each value is
    /// percent-encoded, so `a b` becomes `a%20b`, and so is the route's own path.
    ///
    /// # Errors
    ///
    /// Returns [`UrlForError::NoRoute`] when no route has that name and those parameters, and
    /// [`UrlForError::InvalidValue`] when a value is empty, `.`, `..` or holds a `/`, which
    /// would change the path's segments.
    pub fn path_for<'parameter, Value: Display>(
        &self,
        name: &str,
        parameters: impl IntoIterator<Item = (&'parameter str, Value)>,
    ) -> Result<String, UrlForError> {
        self.find(name, parameters).map(|(_, path)| path)
    }

    fn find<'parameter, Value: Display>(
        &self,
        name: &str,
        parameters: impl IntoIterator<Item = (&'parameter str, Value)>,
    ) -> Result<(&NamedPath, String), UrlForError> {
        let given: Vec<(&str, String)> = parameters
            .into_iter()
            .map(|(parameter, value)| (parameter, value.to_string()))
            .collect();
        let route = self
            .0
            .iter()
            .find(|route| route.name == name && route.takes(&given))
            .ok_or_else(|| UrlForError::NoRoute {
                name: name.to_owned(),
                parameters: given.iter().map(|(name, _)| (*name).to_owned()).collect(),
            })?;
        let mut path = String::new();
        for segment in route.pattern.segments() {
            path.push('/');
            let value = match segment {
                Segment::Literal(literal) => literal,
                Segment::Parameter(parameter) => {
                    let value = given
                        .iter()
                        .find(|(name, _)| name == parameter)
                        .map_or("", |(_, value)| value.as_str());
                    // a client resolves `.` and `..` away, which would change the path's segments
                    if matches!(value, "" | "." | "..") || value.contains('/') {
                        return Err(UrlForError::InvalidValue {
                            name: name.to_owned(),
                            parameter: parameter.clone(),
                            value: value.to_owned(),
                        });
                    }
                    value
                }
            };
            path.push_str(&percent_encode(value, SEGMENT_SAFE));
        }
        Ok((route, path))
    }

    /// The absolute URL of the route named `name`, like Starlette's `request.url_for`: the [`path_for`](Self::path_for) after the request's [`base_url`](crate::base_url).
    ///
    /// A WebSocket route's URL starts with `ws://`, or `wss://` when the request came over `https`.
    ///
    /// # Errors
    ///
    /// Returns the [`UrlForError`] of [`path_for`](Self::path_for).
    pub fn url_for<'parameter, Body, Value: Display>(
        &self,
        request: &http::Request<Body>,
        name: &str,
        parameters: impl IntoIterator<Item = (&'parameter str, Value)>,
    ) -> Result<String, UrlForError> {
        let (route, path) = self.find(name, parameters)?;
        let base = base_url_for(request, route.protocol);
        Ok(format!("{}{path}", base.trim_end_matches('/')))
    }
}

/// Why no URL could be built for a route name, like Starlette's `NoMatchFound`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UrlForError {
    /// No route has this name and exactly these parameters.
    #[error("no route is named `{name}` with the parameters {}", ParameterList(.parameters))]
    NoRoute {
        /// The name asked for.
        name: String,
        /// The names of the parameters given.
        parameters: Vec<String>,
    },
    /// A value that would not stay one path segment: empty, `.`, `..`, or holding a `/`.
    #[error(
        "the parameter `{parameter}` of the route `{name}` can't be {value:?}, since a path segment is neither empty, `.` nor `..`, nor holds a `/`"
    )]
    InvalidValue {
        /// The route's name.
        name: String,
        /// The parameter given the value.
        parameter: String,
        /// The value given.
        value: String,
    },
}

struct ParameterList<'parameters>(&'parameters [String]);

impl Display for ParameterList<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return formatter.write_str("(none)");
        }
        let quoted: Vec<String> = self.0.iter().map(|name| format!("`{name}`")).collect();
        formatter.write_str(&quoted.join(", "))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::header::HOST;
    use proptest::prelude::*;

    use super::*;
    use crate::parse::percent_decode;

    fn named(routes: &[(&str, &str)]) -> RouteUrls {
        let patterns: Vec<(&str, PathPattern)> = routes
            .iter()
            .map(|(name, path)| (*name, PathPattern::parse(path).unwrap()))
            .collect();
        RouteUrls::new(patterns.iter().map(|(name, pattern)| {
            let protocol = if name.starts_with("ws_") {
                Protocol::WebSocket
            } else {
                Protocol::Http
            };
            (*name, pattern, protocol)
        }))
    }

    fn urls() -> RouteUrls {
        named(&[
            ("read_item", "/items/{item_id}"),
            ("read_item", "/items/{item_id}/{part}"),
            ("read_user", "/users/{user_id}/items/{item_id}"),
            ("root", "/"),
            ("cafe", "/caf\u{e9} menu/{dish}/"),
            ("ws_chat", "/chat/{room}"),
        ])
    }

    #[test]
    fn fills_the_parameters_of_the_route_named() {
        let urls = urls();

        assert_eq!(
            urls.path_for("read_item", [("item_id", 5)]).unwrap(),
            "/items/5"
        );
        assert_eq!(
            urls.path_for("read_item", [("part", "a"), ("item_id", "b")])
                .unwrap(),
            "/items/b/a"
        );
        assert_eq!(
            urls.path_for("read_user", [("item_id", "x"), ("user_id", "u")])
                .unwrap(),
            "/users/u/items/x"
        );
        assert_eq!(urls.path_for::<&str>("root", []).unwrap(), "/");
    }

    #[test]
    fn percent_encodes_what_a_segment_cannot_hold() {
        assert_eq!(
            urls()
                .path_for("read_item", [("item_id", "a b?#%é:@")])
                .unwrap(),
            "/items/a%20b%3F%23%25%C3%A9:@"
        );
        assert_eq!(
            urls().path_for("cafe", [("dish", "tea")]).unwrap(),
            "/caf%C3%A9%20menu/tea/"
        );
    }

    #[test]
    fn names_the_route_and_parameters_it_could_not_match() {
        let urls = urls();

        let unknown = urls.path_for("nothing", [("a", "1")]).unwrap_err();
        let missing = urls.path_for::<&str>("read_item", []).unwrap_err();
        let extra = urls
            .path_for("read_item", [("item_id", "1"), ("extra", "2")])
            .unwrap_err();
        let twice = urls
            .path_for("read_item", [("item_id", "1"), ("item_id", "2")])
            .unwrap_err();

        assert_eq!(
            unknown.to_string(),
            "no route is named `nothing` with the parameters `a`"
        );
        assert_eq!(
            missing.to_string(),
            "no route is named `read_item` with the parameters (none)"
        );
        assert_eq!(
            extra,
            UrlForError::NoRoute {
                name: "read_item".to_owned(),
                parameters: vec!["item_id".to_owned(), "extra".to_owned()]
            }
        );
        assert_eq!(
            twice.to_string(),
            "no route is named `read_item` with the parameters `item_id`, `item_id`"
        );
    }

    #[test]
    fn refuses_a_value_that_is_not_one_segment() {
        let urls = urls();

        let empty = urls.path_for("read_item", [("item_id", "")]).unwrap_err();
        let slash = urls
            .path_for("read_item", [("item_id", "a/b")])
            .unwrap_err();
        let dots = [".", ".."].map(|value| urls.path_for("read_item", [("item_id", value)]));

        assert_eq!(
            empty.to_string(),
            r#"the parameter `item_id` of the route `read_item` can't be "", since a path segment is neither empty, `.` nor `..`, nor holds a `/`"#
        );
        assert_eq!(
            slash,
            UrlForError::InvalidValue {
                name: "read_item".to_owned(),
                parameter: "item_id".to_owned(),
                value: "a/b".to_owned()
            }
        );
        assert!(
            dots.iter()
                .all(|dot| matches!(dot, Err(UrlForError::InvalidValue { .. }))),
            "{dots:?}"
        );
        assert_eq!(
            urls.path_for("read_item", [("item_id", "...")]).unwrap(),
            "/items/..."
        );
    }

    proptest! {
        #[test]
        fn a_value_it_accepts_comes_back_as_one_decoded_segment(value in "\\PC*") {
            let urls = urls();
            if let Ok(path) = urls.path_for("read_item", [("item_id", &value)]) {
                let segment = path.strip_prefix("/items/").unwrap();
                prop_assert!(!segment.contains('/'));
                prop_assert_eq!(percent_decode(segment).unwrap(), value.as_str());
            } else {
                prop_assert!(matches!(value.as_str(), "" | "." | "..") || value.contains('/'));
            }
        }
    }

    #[test]
    fn puts_the_base_url_in_front() {
        let request = http::Request::builder()
            .header(HOST, "example.com:8080")
            .body(())
            .unwrap();

        assert_eq!(
            urls()
                .url_for(&request, "read_item", [("item_id", 5)])
                .unwrap(),
            "http://example.com:8080/items/5"
        );
        assert_eq!(
            urls().url_for::<_, &str>(&request, "root", []).unwrap(),
            "http://example.com:8080/"
        );
        assert_eq!(
            urls()
                .url_for(&request, "ws_chat", [("room", "a")])
                .unwrap(),
            "ws://example.com:8080/chat/a"
        );
    }
}
