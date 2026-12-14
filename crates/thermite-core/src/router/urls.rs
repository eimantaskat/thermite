use std::fmt::{self, Display};
use std::sync::Arc;

use super::path::{PathPattern, Segment};
use crate::connection::{Protocol, base_url_for};
use crate::description::RouteName;
use crate::parse::percent_encode;
use crate::route_error::RouteError;
#[cfg(feature = "static-files")]
use crate::static_files::is_file_name;

// what a path segment may hold as it is, beside the unreserved characters, apart from `/`
const SEGMENT_SAFE: &str = "!$&'()*+,;=:@";

// the one parameter of a mount, the path of a file below it
#[cfg(feature = "static-files")]
const MOUNT_PARAMETER: &str = "path";

/// The paths of the app's named routes and mounts, which build the URL of a route from its name, like Starlette's `url_for`.
///
/// [`Router::urls`](crate::Router::urls) makes it once the routes are added. An app puts it in
/// the extensions of the requests whose route builds URLs, where a handler finds it; middleware
/// doesn't get it.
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

// what a name leads to
#[derive(Debug, Clone)]
pub(crate) enum Target {
    Route {
        pattern: PathPattern,
        protocol: Protocol,
    },
    // the mount's path as written, without a trailing `/` and empty at the root, and its decoded segments
    #[cfg(feature = "static-files")]
    Mount { path: String, segments: Vec<String> },
}

impl Target {
    fn parameters(&self) -> Vec<&str> {
        let mut parameters: Vec<&str> = match self {
            Self::Route { pattern, .. } => pattern.parameter_names().collect(),
            #[cfg(feature = "static-files")]
            Self::Mount { .. } => vec![MOUNT_PARAMETER],
        };
        parameters.sort_unstable();
        parameters
    }

    // two routes with the same URL, such as a GET and a POST, may share a name
    fn same_url(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Route { pattern, protocol },
                Self::Route {
                    pattern: other_pattern,
                    protocol: other_protocol,
                },
            ) => pattern.segments() == other_pattern.segments() && protocol == other_protocol,
            #[cfg(feature = "static-files")]
            (
                Self::Mount { segments, .. },
                Self::Mount {
                    segments: other_segments,
                    ..
                },
            ) => segments == other_segments,
            #[cfg(feature = "static-files")]
            _ => false,
        }
    }

    fn path(&self) -> &str {
        match self {
            Self::Route { pattern, .. } => pattern.as_str(),
            #[cfg(feature = "static-files")]
            Self::Mount { path, .. } if path.is_empty() => "/",
            #[cfg(feature = "static-files")]
            Self::Mount { path, .. } => path,
        }
    }

    fn protocol(&self) -> Protocol {
        match self {
            Self::Route { protocol, .. } => *protocol,
            #[cfg(feature = "static-files")]
            Self::Mount { .. } => Protocol::Http,
        }
    }
}

#[derive(Debug, Clone)]
struct NamedPath {
    name: RouteName,
    target: Target,
}

impl NamedPath {
    // the same parameter names, in any order, as Starlette asks; a pattern names each at most once
    fn takes(&self, given: &[(&str, String)]) -> bool {
        let parameters = self.target.parameters();
        given.len() == parameters.len()
            && parameters
                .iter()
                .all(|parameter| given.iter().any(|(name, _)| name == parameter))
    }

    // a name given by hand is one route's, or that of routes sharing a URL
    fn clashes_with(&self, other: &Self) -> bool {
        self.name.as_str() == other.name.as_str()
            && (matches!(self.name, RouteName::Given(_))
                || matches!(other.name, RouteName::Given(_)))
            && self.target.parameters() == other.target.parameters()
            && !self.target.same_url(&other.target)
    }
}

// the names of a router's routes and mounts as they are added
#[derive(Default)]
pub(crate) struct Names(Vec<NamedPath>);

// each name with its path, as the router lists its routes
impl fmt::Debug for Names {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(
                self.0
                    .iter()
                    .map(|named| format!("{} {}", named.name.as_str(), named.target.path())),
            )
            .finish()
    }
}

impl Names {
    // checked before the route is added and kept after, so a refused route leaves no name
    pub(crate) fn check(&self, name: &RouteName, target: &Target) -> Result<(), RouteError> {
        if name.as_str().is_empty() {
            return Err(RouteError::EmptyRouteName {
                path: target.path().to_owned(),
            });
        }
        let added = NamedPath {
            name: name.clone(),
            target: target.clone(),
        };
        match self.0.iter().find(|named| named.clashes_with(&added)) {
            Some(named) => Err(RouteError::DuplicateRouteName {
                name: name.as_str().to_owned(),
                path: target.path().to_owned(),
                other: named.target.path().to_owned(),
            }),
            None => Ok(()),
        }
    }

    pub(crate) fn push(&mut self, name: RouteName, target: Target) {
        self.0.push(NamedPath { name, target });
    }

    pub(crate) fn urls(&self) -> RouteUrls {
        RouteUrls(self.0.iter().cloned().collect())
    }
}

impl RouteUrls {
    /// The path of the route or mount named `name`, its `{parameters}` replaced by `parameters`, like Starlette's `url_path_for`.
    ///
    /// A route takes exactly its path parameters, in any order. Each value is
    /// percent-encoded, so `a b` becomes `a%20b`, and so is the route's own path. A mount takes
    /// one parameter, `path`, the path of a file below it such as `css/site.css`, each of whose
    /// segments is percent-encoded.
    ///
    /// # Errors
    ///
    /// Returns [`UrlForError::NoRoute`] when no route has that name and those parameters,
    /// [`UrlForError::Ambiguous`] when routes at different paths share them,
    /// [`UrlForError::InvalidValue`] when a route's value is empty, `.`, `..` or holds a `/`,
    /// which would change the path's segments, and [`UrlForError::InvalidFilePath`] when a
    /// mount's path is not relative or has a segment that is not a plain file name.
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
        let parameter_names = || given.iter().map(|(name, _)| (*name).to_owned()).collect();
        let mut matching = self
            .0
            .iter()
            .filter(|named| named.name.as_str() == name && named.takes(&given));
        let Some(named) = matching.next() else {
            return Err(UrlForError::NoRoute {
                name: name.to_owned(),
                parameters: parameter_names(),
            });
        };
        if matching.any(|other| !other.target.same_url(&named.target)) {
            return Err(UrlForError::Ambiguous {
                name: name.to_owned(),
                parameters: parameter_names(),
            });
        }
        let path = match &named.target {
            Target::Route { pattern, .. } => route_path(name, pattern, &given)?,
            #[cfg(feature = "static-files")]
            Target::Mount { segments, .. } => mount_path(name, segments, &given)?,
        };
        Ok((named, path))
    }

    /// The absolute URL of the route or mount named `name`, like Starlette's `request.url_for`: the [`path_for`](Self::path_for) after the request's [`base_url`](crate::base_url).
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
        let (named, path) = self.find(name, parameters)?;
        let base = base_url_for(request, named.target.protocol());
        Ok(format!("{}{path}", base.trim_end_matches('/')))
    }
}

fn route_path(
    name: &str,
    pattern: &PathPattern,
    given: &[(&str, String)],
) -> Result<String, UrlForError> {
    let mut path = String::new();
    for segment in pattern.segments() {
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
    Ok(path)
}

// a mount takes only `path`, which `takes` has checked was given
#[cfg(feature = "static-files")]
fn mount_path(
    name: &str,
    mount: &[String],
    given: &[(&str, String)],
) -> Result<String, UrlForError> {
    let file = given.first().map_or("", |(_, value)| value.as_str());
    // one rule for what a file's path may be: each segment one plain name, as the mount reads it
    if file
        .split('/')
        .any(|segment| matches!(segment, "" | "." | "..") || !is_file_name(segment))
    {
        return Err(UrlForError::InvalidFilePath {
            name: name.to_owned(),
            path: file.to_owned(),
        });
    }
    let mut path = String::new();
    for segment in mount.iter().map(String::as_str).chain(file.split('/')) {
        path.push('/');
        path.push_str(&percent_encode(segment, SEGMENT_SAFE));
    }
    Ok(path)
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
    /// Routes at different paths share this name and these parameters, as handlers of the same name in different modules can.
    #[error(
        "routes at different paths are named `{name}` with the parameters {}, so a name given by hand has to tell them apart",
        ParameterList(.parameters)
    )]
    Ambiguous {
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
    /// A mount's file path that is not relative, or has a segment that is not a plain file name.
    ///
    /// Such a segment is empty, `.` or `..`, or holds a NUL; on Windows also one holding a backslash
    /// or a colon, such as a drive, or ending in a dot or a space. A mount refuses or reads
    /// these differently, so a URL holds none of them.
    #[error(
        "the path of a file in the mount `{name}` can't be {path:?}, since a file's path is relative and each of its segments a plain file name"
    )]
    InvalidFilePath {
        /// The mount's name.
        name: String,
        /// The path given.
        path: String,
    },
    /// The request carries no route table to look the name up in, for the reason a front-end gives.
    #[error("no URL can be built for `{name}`, since the request carries no route table: {reason}")]
    NoRouteTable {
        /// The name asked for.
        name: String,
        /// Why the request carries none, and what to change.
        reason: &'static str,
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

    fn route(path: &str, protocol: Protocol) -> Target {
        Target::Route {
            pattern: PathPattern::parse(path).unwrap(),
            protocol,
        }
    }

    fn named(routes: &[(&str, &str)]) -> RouteUrls {
        let mut names = Names::default();
        for (name, path) in routes {
            let protocol = if name.starts_with("ws_") {
                Protocol::WebSocket
            } else {
                Protocol::Http
            };
            let name = RouteName::Function((*name).to_owned());
            let target = route(path, protocol);
            names.check(&name, &target).unwrap();
            names.push(name, target);
        }
        names.urls()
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

    #[test]
    fn refuses_a_name_routes_at_different_paths_share() {
        let urls = named(&[
            ("read", "/v1/items/{item_id}"),
            ("read", "/v2/items/{item_id}"),
            ("read", "/v2/items/{item_id}/{part}"),
        ]);

        let ambiguous = urls.path_for("read", [("item_id", 1)]).unwrap_err();

        assert_eq!(
            ambiguous,
            UrlForError::Ambiguous {
                name: "read".to_owned(),
                parameters: vec!["item_id".to_owned()]
            }
        );
        assert_eq!(
            ambiguous.to_string(),
            "routes at different paths are named `read` with the parameters `item_id`, so a name given by hand has to tell them apart"
        );
        assert_eq!(
            urls.path_for("read", [("item_id", "1"), ("part", "a")])
                .unwrap(),
            "/v2/items/1/a"
        );
    }

    #[test]
    fn routes_at_the_same_path_share_a_name() {
        let mut names = Names::default();
        let given = RouteName::Given("items".to_owned());
        names.push(given.clone(), route("/items", Protocol::Http));

        assert_eq!(
            names.check(&given, &route("/items", Protocol::Http)),
            Ok(())
        );
        names.push(given, route("/items", Protocol::Http));
        names.push(
            RouteName::Function("items".to_owned()),
            route("/items", Protocol::Http),
        );

        assert_eq!(
            names.urls().path_for::<&str>("items", []).unwrap(),
            "/items"
        );
    }

    #[test]
    fn refuses_a_name_given_by_hand_twice_for_different_paths() {
        let mut names = Names::default();
        names.push(
            RouteName::Given("home".to_owned()),
            route("/", Protocol::Http),
        );
        names.push(
            RouteName::Function("read".to_owned()),
            route("/items/{item_id}", Protocol::Http),
        );

        let given_twice = names.check(
            &RouteName::Function("home".to_owned()),
            &route("/home", Protocol::Http),
        );
        let given_after = names.check(
            &RouteName::Given("read".to_owned()),
            &route("/other/{item_id}", Protocol::Http),
        );
        let over_websocket = names.check(
            &RouteName::Given("home".to_owned()),
            &route("/", Protocol::WebSocket),
        );

        assert_eq!(
            given_twice,
            Err(RouteError::DuplicateRouteName {
                name: "home".to_owned(),
                path: "/home".to_owned(),
                other: "/".to_owned()
            })
        );
        assert!(
            matches!(given_after, Err(RouteError::DuplicateRouteName { .. })),
            "{given_after:?}"
        );
        assert!(
            matches!(over_websocket, Err(RouteError::DuplicateRouteName { .. })),
            "{over_websocket:?}"
        );
        assert_eq!(
            names.check(
                &RouteName::Given("read".to_owned()),
                &route("/other/{item_id}/{part}", Protocol::Http)
            ),
            Ok(())
        );
    }

    #[test]
    fn debug_output_lists_each_name_with_its_path() {
        let mut names = Names::default();
        names.push(
            RouteName::Given("item".to_owned()),
            route("/items/{item_id}", Protocol::Http),
        );

        assert_eq!(format!("{names:?}"), r#"["item /items/{item_id}"]"#);
    }

    #[test]
    fn refuses_an_empty_name() {
        let checked = Names::default().check(
            &RouteName::Given(String::new()),
            &route("/items", Protocol::Http),
        );

        assert_eq!(
            checked,
            Err(RouteError::EmptyRouteName {
                path: "/items".to_owned()
            })
        );
    }

    #[cfg(feature = "static-files")]
    fn mount_at(path: &str) -> Target {
        let segments = if path.is_empty() {
            Vec::new()
        } else {
            super::super::path::decode_segments(path)
                .unwrap()
                .iter()
                .map(|segment| segment.as_ref().to_owned())
                .collect()
        };
        Target::Mount {
            path: path.to_owned(),
            segments,
        }
    }

    #[cfg(feature = "static-files")]
    fn mounts() -> RouteUrls {
        let mut names = Names::default();
        for (name, path) in [("static", "/static"), ("root", "")] {
            let name = RouteName::Given(name.to_owned());
            let target = mount_at(path);
            names.check(&name, &target).unwrap();
            names.push(name, target);
        }
        names.urls()
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn builds_the_path_of_a_file_in_a_mount() {
        let urls = mounts();

        assert_eq!(
            urls.path_for("static", [("path", "css/site.css")]).unwrap(),
            "/static/css/site.css"
        );
        assert_eq!(
            urls.path_for("static", [("path", "a b/caf\u{e9}?.txt")])
                .unwrap(),
            "/static/a%20b/caf%C3%A9%3F.txt"
        );
        assert_eq!(
            urls.path_for("root", [("path", "index.html")]).unwrap(),
            "/index.html"
        );
        assert!(matches!(
            urls.path_for::<&str>("static", []),
            Err(UrlForError::NoRoute { .. })
        ));
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn refuses_a_file_path_that_is_not_relative() {
        let urls = mounts();

        let refused = [
            "",
            "/css/site.css",
            "css//site.css",
            "css/",
            "./a",
            "a/../b",
            "..",
        ]
        .map(|path| urls.path_for("static", [("path", path)]));

        assert_eq!(
            refused[1],
            Err(UrlForError::InvalidFilePath {
                name: "static".to_owned(),
                path: "/css/site.css".to_owned()
            })
        );
        assert_eq!(
            refused[1].as_ref().unwrap_err().to_string(),
            r#"the path of a file in the mount `static` can't be "/css/site.css", since a file's path is relative and each of its segments a plain file name"#
        );
        assert!(
            refused
                .iter()
                .all(|path| matches!(path, Err(UrlForError::InvalidFilePath { .. }))),
            "{refused:?}"
        );
        assert_eq!(
            urls.path_for("static", [("path", "...a")]).unwrap(),
            "/static/...a"
        );
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn refuses_a_file_name_the_mount_would_refuse_or_split() {
        let urls = mounts();
        let path_for = |path: &str| urls.path_for("static", [("path", path)]);

        let windows_only = ["a\\b", "C:", "c:/x", "name.", "name "];

        assert!(matches!(
            path_for("a\u{0}b"),
            Err(UrlForError::InvalidFilePath { .. })
        ));
        for path in windows_only {
            assert_eq!(
                path_for(path).is_err(),
                cfg!(windows),
                "{path:?}: {:?}",
                path_for(path)
            );
        }
        assert_eq!(path_for("a.b c.txt").unwrap(), "/static/a.b%20c.txt");
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn a_mount_and_a_route_of_the_same_name_and_parameters_clash() {
        let mut names = Names::default();
        names.push(RouteName::Given("files".to_owned()), mount_at("/files"));

        let checked = names.check(
            &RouteName::Function("files".to_owned()),
            &route("/download/{path}", Protocol::Http),
        );

        assert!(
            matches!(checked, Err(RouteError::DuplicateRouteName { .. })),
            "{checked:?}"
        );
        assert_eq!(
            names.check(&RouteName::Given("files".to_owned()), &mount_at("/files")),
            Ok(())
        );
    }

    #[cfg(feature = "static-files")]
    fn mounted(paths: &[(&str, &str)]) -> crate::Router {
        let mut router = crate::Router::new();
        for (name, path) in paths {
            let files = crate::StaticFiles::new("unchecked")
                .check_dir(false)
                .name(*name);
            router.mount(*path, files).unwrap();
        }
        router
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn percent_encodes_the_mount_path_itself() {
        let urls = mounted(&[
            ("spaced", "/my files"),
            ("cafe", "/caf\u{e9}/menu"),
            ("encoded", "/a%20b/"),
        ])
        .urls();

        assert_eq!(
            urls.path_for("spaced", [("path", "a.txt")]).unwrap(),
            "/my%20files/a.txt"
        );
        assert_eq!(
            urls.path_for("cafe", [("path", "tea")]).unwrap(),
            "/caf%C3%A9/menu/tea"
        );
        assert_eq!(
            urls.path_for("encoded", [("path", "c")]).unwrap(),
            "/a%20b/c"
        );
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn a_name_on_a_root_mount_clashes_with_one_elsewhere() {
        let mut router = mounted(&[("files", "/")]);

        let clash = router.mount(
            "/other",
            crate::StaticFiles::new("unchecked")
                .check_dir(false)
                .name("files"),
        );

        assert_eq!(
            clash,
            Err(RouteError::DuplicateRouteName {
                name: "files".to_owned(),
                path: "/other".to_owned(),
                other: "/".to_owned()
            })
        );
    }

    #[test]
    fn paths_written_encoded_or_not_are_the_same_url() {
        let mut names = Names::default();
        let given = RouteName::Given("menu".to_owned());
        names.push(given.clone(), route("/caf%C3%A9 menu", Protocol::Http));

        assert_eq!(
            names.check(&given, &route("/caf\u{e9}%20menu", Protocol::Http)),
            Ok(())
        );
    }
}
