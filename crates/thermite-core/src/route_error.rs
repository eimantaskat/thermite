use std::fmt;
#[cfg(feature = "static-files")]
use std::path::PathBuf;
use std::time::Duration;

use http::{Method, StatusCode};

use crate::description::ParameterLocation;
#[cfg(feature = "websocket")]
use crate::websocket::{InvalidOrigin, WebSocketSetting};

/// Why a route, router or mount could not be added.
///
/// Each variant names the route's path, so the message says which route to fix.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RouteError {
    /// A path that does not start with `/`.
    #[error("path `{path}` must start with `/`")]
    MissingLeadingSlash {
        /// The route's path, prefix included.
        path: String,
    },
    /// A router prefix that does not start with `/`, or ends with one.
    #[error("prefix `{prefix}` of `{path}` must start with `/` and must not end with `/`")]
    InvalidPrefix {
        /// The prefix as given.
        prefix: String,
        /// The route's path, prefix included.
        path: String,
    },
    /// A path segment with braces that is not a single `{name}`.
    #[error("path `{path}` has an invalid parameter segment `{segment}`")]
    InvalidParameter {
        /// The route's path, prefix included.
        path: String,
        /// The segment as written in the path.
        segment: String,
    },
    /// A path segment with a `%` not followed by two hex digits, or escapes that decode to invalid UTF-8.
    #[error("path `{path}` has an invalid percent escape in segment `{segment}`")]
    InvalidPercentEncoding {
        /// The route's path, prefix included.
        path: String,
        /// The segment as written in the path.
        segment: String,
    },
    /// A path that names the same parameter twice.
    #[error("path `{path}` uses the parameter `{name}` more than once")]
    DuplicateParameter {
        /// The route's path, prefix included.
        path: String,
        /// The parameter's name.
        name: String,
    },
    /// Two parameters declared with the same name in the same place.
    #[error("{location} parameter `{name}` of `{path}` is declared more than once")]
    DuplicateDeclaration {
        /// The route's path, prefix included.
        path: String,
        /// Where the parameter is read from.
        location: ParameterLocation,
        /// The parameter's name.
        name: String,
    },
    /// A path parameter declared without a `{name}` segment in the path.
    #[error("path `{path}` has no segment `{{{name}}}` for its path parameter `{name}`")]
    UnknownPathParameter {
        /// The route's path, prefix included.
        path: String,
        /// The parameter's name.
        name: String,
    },
    /// A `{name}` segment in the path with no path parameter declared for it.
    #[error("path `{path}` has the segment `{{{name}}}` but no path parameter `{name}`")]
    UndeclaredPathParameter {
        /// The route's path, prefix included.
        path: String,
        /// The name in the segment.
        name: String,
    },
    /// A path parameter declared as optional or with a default, which a path cannot leave out.
    #[error("path parameter `{name}` of `{path}` cannot be optional or have a default")]
    OptionalPathParameter {
        /// The route's path, prefix included.
        path: String,
        /// The parameter's name.
        name: String,
    },
    /// A parameter whose schema cannot be read from where it is declared.
    #[error("{location} parameter `{name}` of `{path}` must be {}", allowed_types(*.location))]
    UnsupportedParameterType {
        /// The route's path, prefix included.
        path: String,
        /// Where the parameter is read from.
        location: ParameterLocation,
        /// The parameter's name.
        name: String,
    },
    /// A header parameter whose name is not a valid header name.
    #[error("header parameter `{name}` of `{path}` is not a valid header name")]
    InvalidHeaderName {
        /// The route's path, prefix included.
        path: String,
        /// The parameter's name.
        name: String,
    },
    /// An API key scheme reading a header whose name is not a valid header name.
    #[error("an API key of `{path}` is read from `{name}`, which is not a valid header name")]
    InvalidApiKeyHeader {
        /// The route's path, prefix included.
        path: String,
        /// The header the API key is read from.
        name: String,
    },
    /// HTTP basic authentication in a realm that can't go in the `WWW-Authenticate` header.
    #[error(
        "the basic authentication of `{path}` is in the realm {realm:?}, which can't go in a header"
    )]
    InvalidRealm {
        /// The route's path, prefix included.
        path: String,
        /// The realm as written.
        realm: String,
    },
    /// A route declaring more than one body.
    #[error("`{path}` declares more than one body")]
    DuplicateBody {
        /// The route's path, prefix included.
        path: String,
    },
    /// A route reading its body as required in one place and as optional in another.
    #[error("`{path}` reads its body as both required and optional")]
    BodyRequiredAndOptional {
        /// The route's path, prefix included.
        path: String,
    },
    /// A form body whose schema is not an object.
    #[error("the form body of `{path}` must be an object, whose fields are the form's")]
    FormBodyNotObject {
        /// The route's path, prefix included.
        path: String,
    },
    /// A form field that is neither a scalar, a file, nor a list of those.
    #[error("form field `{name}` of `{path}` must be a scalar or a file, or a list of them")]
    UnsupportedFormFieldType {
        /// The route's path, prefix included.
        path: String,
        /// The field's name.
        name: String,
    },
    /// A JSON body whose schema holds a file.
    #[error("the JSON body of `{path}` holds a file, which only a form body can")]
    FileInJsonBody {
        /// The route's path, prefix included.
        path: String,
    },
    /// A form field that takes files, added without the `multipart` feature that reads them.
    #[error("form field `{name}` of `{path}` is a file, which needs the `multipart` feature")]
    FileNeedsMultipart {
        /// The route's path, prefix included.
        path: String,
        /// The field's name.
        name: String,
    },
    /// A response listed with a body at a status sent without one, such as 204.
    #[error("`{path}` lists a body for {status}, a status sent without one")]
    BodyForBodilessStatus {
        /// The route's path, prefix included.
        path: String,
        /// The response's status.
        status: StatusCode,
    },
    /// A response schema holding a field that stays out when missing, which only a request body reads.
    #[error(
        "the {status} response of `{path}` holds `{name}`, a field kept out when missing, \
         which only a request body reads"
    )]
    KeptMissingInResponse {
        /// The route's path, prefix included.
        path: String,
        /// The response's status.
        status: StatusCode,
        /// The field's name.
        name: String,
    },
    /// An object schema with the same field twice.
    #[error("{location} of `{path}` has the field `{name}` more than once in one object")]
    DuplicateField {
        /// The route's path, prefix included.
        path: String,
        /// Where the schema is used.
        location: SchemaLocation,
        /// The field's name.
        name: String,
    },
    /// A field default that its own schema refuses.
    #[error(
        "{location} of `{path}` has a default for `{name}` that is not a valid value of its schema"
    )]
    InvalidDefault {
        /// The route's path, prefix included.
        path: String,
        /// Where the schema is used.
        location: SchemaLocation,
        /// The field's name.
        name: String,
    },
    /// A constraint on a type it does not apply to, or with a value it cannot take.
    ///
    /// Such as `max_length` on a boolean, `gt = 0.5` on an integer, `multiple_of = 0`, or a
    /// `pattern` that is not a valid regular expression.
    #[error("{location} of `{path}` has an invalid constraint: {reason}")]
    InvalidConstraint {
        /// The route's path, prefix included.
        path: String,
        /// Where the schema is used.
        location: SchemaLocation,
        /// What is wrong, naming the constraint and the field holding it.
        reason: String,
    },
    /// A model read from a body, a form or a query, or one inside it, that doesn't say what it does with fields it doesn't have.
    ///
    /// Such fields are refused or dropped only by a choice written down, so a model read where a
    /// client can send them makes the choice; one only sent, or read from the path, headers or
    /// cookies, need not.
    #[error(
        "{location} of `{path}` reads {}, which must choose whether fields it doesn't have are refused or ignored",
        described_model(model.as_deref())
    )]
    UnknownFieldsNotChosen {
        /// The route's path, prefix included.
        path: String,
        /// Where the model is read.
        location: SchemaLocation,
        /// The model's name, or `None` for an object without one.
        model: Option<String>,
    },
    /// A reference to a model that no schema of the route defines.
    #[error("{location} of `{path}` refers to the model `{name}` outside any model of that name")]
    UnresolvedReference {
        /// The route's path, prefix included.
        path: String,
        /// Where the schema is used.
        location: SchemaLocation,
        /// The model's name.
        name: String,
    },
    /// Two different models with the same name, which OpenAPI cannot tell apart.
    #[error("{location} of `{path}` uses two different models named `{name}`")]
    ModelNameConflict {
        /// The route's path, prefix included.
        path: String,
        /// Where the schema is used.
        location: SchemaLocation,
        /// The model's name.
        name: String,
    },
    /// A WebSocket route added with a method other than GET.
    #[cfg(feature = "websocket")]
    #[error("the WebSocket route `{path}` is opened with GET, not {method}")]
    WebSocketMethod {
        /// The method of the route being added.
        method: Method,
        /// The route's path, prefix included.
        path: String,
    },
    /// A WebSocket route declaring a body.
    #[cfg(feature = "websocket")]
    #[error("the WebSocket route `{path}` declares a body, which a handshake does not have")]
    WebSocketBody {
        /// The route's path, prefix included.
        path: String,
    },
    /// A WebSocket route given a body read timeout, which a handshake has no body for.
    #[cfg(feature = "websocket")]
    #[error(
        "the WebSocket route `{path}` has a body read timeout, which a handshake has no body for"
    )]
    WebSocketBodyReadTimeout {
        /// The route's path, prefix included.
        path: String,
    },
    /// A WebSocket route whose handler takes [`BackgroundTasks`](crate::BackgroundTasks), which nothing would run, since a session ends with no response to run them after.
    #[cfg(feature = "websocket")]
    #[error(
        "the WebSocket route `{path}` takes background tasks, which run only after an HTTP response"
    )]
    WebSocketBackgroundTasks {
        /// The route's path, prefix included.
        path: String,
    },
    /// A route's [body read timeout](crate::RouteDescription::with_body_read_timeout) of zero or longer than 365 days.
    #[error(
        "the body read timeout of {timeout:?} for {method} `{path}` is outside the range it takes, {shortest:?} to {longest:?}"
    )]
    BodyReadTimeoutOutOfRange {
        /// The method of the route being added.
        method: Method,
        /// The route's path, prefix included.
        path: String,
        /// The timeout as given.
        timeout: Duration,
        /// The shortest timeout a route takes.
        shortest: Duration,
        /// The longest timeout a route takes.
        longest: Duration,
    },
    /// A WebSocket route given a body limit, which a handshake has no body for.
    #[cfg(feature = "websocket")]
    #[error("the WebSocket route `{path}` has a body limit, which a handshake has no body for")]
    WebSocketBodyLimit {
        /// The route's path, prefix included.
        path: String,
    },
    /// An HTTP route given [`WebSocketLimits`](crate::WebSocketLimits), which only a WebSocket route has.
    #[cfg(feature = "websocket")]
    #[error("the route {method} `{path}` has WebSocket limits, which only a WebSocket route has")]
    WebSocketLimitsOnHttpRoute {
        /// The method of the route being added.
        method: Method,
        /// The route's path, prefix included.
        path: String,
    },
    /// An HTTP route given [`WebSocketOrigins`](crate::WebSocketOrigins), which only a WebSocket route has.
    #[cfg(feature = "websocket")]
    #[error("the route {method} `{path}` has WebSocket origins, which only a WebSocket route has")]
    WebSocketOriginsOnHttpRoute {
        /// The method of the route being added.
        method: Method,
        /// The route's path, prefix included.
        path: String,
    },
    /// WebSocket origins that could not be built, such as one listed with a path, given to a route, a router or the app.
    #[cfg(feature = "websocket")]
    #[error("invalid WebSocket origins{}: {error}", for_route(path.as_deref()))]
    InvalidWebSocketOrigin {
        /// The route given them, prefix included, or `None` when they were set for every route.
        path: Option<String>,
        /// Why the origins could not be built.
        error: InvalidOrigin,
    },
    /// A WebSocket timeout outside the range it takes, given to a route, a router or the app.
    #[cfg(feature = "websocket")]
    #[error(
        "the WebSocket {setting} of {timeout:?}{} is outside the range it takes, {shortest:?} to {longest:?}",
        for_route(path.as_deref())
    )]
    WebSocketTimeoutOutOfRange {
        /// The route given it, prefix included, or `None` when the limits were set for every route.
        path: Option<String>,
        /// The setting given the timeout.
        setting: WebSocketSetting,
        /// The timeout as given.
        timeout: Duration,
        /// The shortest the setting takes.
        shortest: Duration,
        /// The longest the setting takes.
        longest: Duration,
    },
    /// A static files mount path that does not start with `/`, or holds a parameter, an empty segment or an invalid percent escape.
    #[cfg(feature = "static-files")]
    #[error(
        "the mount path `{path}` must start with `/` and hold no parameter, empty segment or invalid percent escape"
    )]
    InvalidMountPath {
        /// The route's path, prefix included.
        path: String,
    },
    /// Two static files mounts at the same path.
    #[cfg(feature = "static-files")]
    #[error("static files are mounted at `{path}` more than once")]
    MountConflict {
        /// The route's path, prefix included.
        path: String,
    },
    /// A static files mount whose directory does not exist or is not a directory.
    #[cfg(feature = "static-files")]
    #[error(
        "the static files mounted at `{path}` come from `{}`, which is not a directory",
        .directory.display()
    )]
    StaticDirectory {
        /// The route's path, prefix included.
        path: String,
        /// The directory given to the mount.
        directory: PathBuf,
    },
    /// A route or mount named with an empty name.
    #[error("the route or mount at `{path}` is given an empty name")]
    EmptyRouteName {
        /// The route's path, prefix included, or the mount's.
        path: String,
    },
    /// A name given by hand that a route or mount at another path, with the same parameters, already goes by.
    ///
    /// Routes at the same path, such as a GET and a POST, may share a name, since they have the same URL.
    #[error(
        "the route or mount at `{path}` is named `{name}`, as is the one at `{other}` with the same parameters, so the name wouldn't tell them apart"
    )]
    DuplicateRouteName {
        /// The name given.
        name: String,
        /// The route's path, prefix included, or the mount's.
        path: String,
        /// The path of the route or mount already named so.
        other: String,
    },
    /// A route that matches the same requests as one already added.
    #[error("{method} `{path}` matches the same requests as the route `{existing}`")]
    Conflict {
        /// The method of the route being added.
        method: Method,
        /// The route's path, prefix included.
        path: String,
        /// The path of the route already added.
        existing: String,
    },
}

/// What is wrong with a schema, wherever it is used.
///
/// A route turns it into a [`RouteError`] naming the route and where the schema sits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaProblem {
    /// An object with the same field twice.
    #[error("has the field `{name}` more than once in one object")]
    DuplicateField {
        /// The field's name.
        name: String,
    },
    /// Two different models with the same name.
    #[error("uses two different models named `{name}`")]
    ModelNameConflict {
        /// The model's name.
        name: String,
    },
    /// A reference to a model that the schema does not define.
    #[error("refers to the model `{name}` outside any model of that name")]
    UnresolvedReference {
        /// The model's name.
        name: String,
    },
    /// A field default that its own schema refuses.
    #[error("has a default for `{name}` that is not a valid value of its schema")]
    InvalidDefault {
        /// The field's name.
        name: String,
    },
    /// A constraint on a type it does not apply to, or with a value it cannot take.
    #[error("has an invalid constraint: {reason}")]
    InvalidConstraint {
        /// What is wrong, naming the constraint and the field holding it.
        reason: String,
    },
}

impl SchemaProblem {
    pub(crate) fn at(self, location: SchemaLocation, path: &str) -> RouteError {
        let path = path.to_owned();
        match self {
            Self::DuplicateField { name } => RouteError::DuplicateField {
                path,
                location,
                name,
            },
            Self::ModelNameConflict { name } => RouteError::ModelNameConflict {
                path,
                location,
                name,
            },
            Self::UnresolvedReference { name } => RouteError::UnresolvedReference {
                path,
                location,
                name,
            },
            Self::InvalidDefault { name } => RouteError::InvalidDefault {
                path,
                location,
                name,
            },
            Self::InvalidConstraint { reason } => RouteError::InvalidConstraint {
                path,
                location,
                reason,
            },
        }
    }
}

/// Where a schema with a problem is used in a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SchemaLocation {
    /// A parameter read from the given place.
    Parameter(ParameterLocation),
    /// The request body.
    Body,
    /// The response with the given status.
    Response(StatusCode),
}

impl fmt::Display for SchemaLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter(location) => write!(formatter, "{location} parameter"),
            Self::Body => formatter.write_str("body"),
            Self::Response(status) => write!(formatter, "response {}", status.as_str()),
        }
    }
}

fn described_model(model: Option<&str>) -> String {
    model.map_or_else(
        || "an unnamed object".to_owned(),
        |model| format!("the model `{model}`"),
    )
}

#[cfg(feature = "websocket")]
fn for_route(path: Option<&str>) -> String {
    path.map(|path| format!(" for `{path}`"))
        .unwrap_or_default()
}

fn allowed_types(location: ParameterLocation) -> &'static str {
    match location {
        ParameterLocation::Path | ParameterLocation::Cookie => {
            "a string, integer, number or boolean"
        }
        ParameterLocation::Query | ParameterLocation::Header => {
            "a string, integer, number or boolean, or a list of those"
        }
    }
}
