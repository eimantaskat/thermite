mod response;

use std::time::Duration;
use std::{fmt, mem};

use http::{HeaderName, Method, StatusCode};
use serde_json::Value;

use crate::decoder::{BodyDecoder, Decoder};
use crate::parse::InputLimits;
#[cfg(feature = "rate-limit")]
use crate::rate_limit::RateLimit;
use crate::request_body::ReadTimeout;
use crate::response::allows_body;
use crate::schema::{Field, Schema, UnknownFields};
use crate::security::SecuritySchemeDescription;
#[cfg(feature = "websocket")]
use crate::websocket::{IntoWebSocketOrigins, InvalidOrigin, WebSocketLimits, WebSocketOrigins};
pub use response::ResponseDescription;
#[cfg(feature = "openapi")]
pub(crate) use response::SUCCESSFUL_RESPONSE;

/// A route as data: its method and path, what it reads from a request, and what it answers.
///
/// The core validates requests and writes the OpenAPI document from it, without knowing the
/// handler's argument types. Front-ends build one per route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDescription {
    method: Method,
    path: String,
    name: Option<RouteName>,
    tags: Vec<String>,
    docs: OperationDocs,
    // kept so that registering the route can report it, like a second body
    invalid_prefix: Option<String>,
    declarations: Declarations,
    responses: Vec<ResponseDescription>,
    security: Vec<SecuritySchemeDescription>,
    // outermost first, each once
    scopes: Vec<String>,
    body_limit: Option<usize>,
    body_read_timeout: ReadTimeout,
    input_limits: InputLimits,
    #[cfg(feature = "rate-limit")]
    rate_limit: Option<RateLimit>,
    #[cfg(feature = "websocket")]
    websocket_limits: Option<WebSocketLimits>,
    #[cfg(feature = "websocket")]
    websocket_origins: Option<Result<WebSocketOrigins, InvalidOrigin>>,
}

// what the docs show of a route beside what it reads and answers
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OperationDocs {
    pub(crate) summary: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) response_description: Option<String>,
    pub(crate) operation_id: Option<String>,
    pub(crate) deprecated: bool,
    pub(crate) in_schema: bool,
}

impl Default for OperationDocs {
    fn default() -> Self {
        Self {
            summary: None,
            description: None,
            response_description: None,
            operation_id: None,
            deprecated: false,
            in_schema: true,
        }
    }
}

#[cfg(feature = "openapi")]
impl OperationDocs {
    pub(crate) fn response_description(&self) -> &str {
        self.response_description
            .as_deref()
            .unwrap_or(SUCCESSFUL_RESPONSE)
    }
}

// what the router checks and keeps of a description
pub(crate) struct DescriptionParts {
    pub(crate) declarations: Declarations,
    pub(crate) responses: Vec<ResponseDescription>,
    pub(crate) security: Vec<SecuritySchemeDescription>,
    #[cfg(feature = "openapi")]
    pub(crate) scopes: Vec<String>,
}

// what one handler or dependency declares, with what its dependencies declare nested inside
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Declarations {
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) body: Body,
    pub(crate) dependencies: Vec<Declarations>,
    pub(crate) unknown_query_parameters: UnknownFields,
    // a query model that doesn't say what it does with unknown parameters, which the route refuses
    pub(crate) query_model_not_choosing: Option<String>,
}

// where dependency groups go among those already declared
#[derive(Debug, Clone, Copy)]
enum Placed {
    First,
    Last,
}

// a second body is kept as a state of its own so that registering the route can report it
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Body {
    #[default]
    NotDeclared,
    Declared(Schema, BodyEncoding, BodyPresence),
    DeclaredTwice,
}

// whether a request may leave the body out, which an empty body does
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BodyPresence {
    #[default]
    Required,
    Optional,
}

// how the body is read; a decoder only ever reads JSON
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BodyEncoding {
    Json(Option<Decoder>),
    // form fields, from an urlencoded or a multipart body
    Form,
}

impl Default for BodyEncoding {
    fn default() -> Self {
        Self::Json(None)
    }
}

impl BodyEncoding {
    // whether two declarations read the body the same way, whatever decoder each brings
    pub(crate) fn reads_like(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Json(_), Self::Json(_)) | (Self::Form, Self::Form)
        )
    }

    // a form model holding files is multipart, the only form encoding that can carry a file
    #[cfg(feature = "openapi")]
    pub(crate) fn media_type(&self, schema: &Schema) -> &'static str {
        let has_files = || {
            schema
                .fields()
                .is_some_and(|fields| fields.iter().any(|field| field.schema().takes_files()))
        };
        match self {
            Self::Json(_) => "application/json",
            Self::Form if has_files() => "multipart/form-data",
            Self::Form => "application/x-www-form-urlencoded",
        }
    }
}

impl RouteDescription {
    /// A route for `method` at `path`, which declares nothing yet.
    #[must_use]
    pub fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            name: None,
            tags: Vec::new(),
            docs: OperationDocs::default(),
            invalid_prefix: None,
            declarations: Declarations::default(),
            responses: Vec::new(),
            security: Vec::new(),
            scopes: Vec::new(),
            body_limit: None,
            body_read_timeout: ReadTimeout::Server,
            input_limits: InputLimits::default(),
            #[cfg(feature = "rate-limit")]
            rate_limit: None,
            #[cfg(feature = "websocket")]
            websocket_limits: None,
            #[cfg(feature = "websocket")]
            websocket_origins: None,
        }
    }

    /// Names the route by hand, for [`RouteUrls`](crate::RouteUrls) to find it, which also gives the operation its summary and id in the docs.
    ///
    /// Adding the route fails when the name is empty, or when another route with the same
    /// path parameters but another path already goes by it. Routes at the same path, such as
    /// a GET and a POST, may share it, since they have the same URL. It replaces a
    /// [function name](Self::with_function_name).
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(RouteName::Given(name.into()));
        self
    }

    /// Names the route after the function that handles it, as [`with_name`](Self::with_name) does, except that several routes may share it.
    ///
    /// Functions in different modules can share a name, so adding the route never fails for it:
    /// [`RouteUrls`](crate::RouteUrls) instead refuses to build a URL from a name that routes at
    /// different paths share. It replaces a name given by hand.
    #[must_use]
    pub fn with_function_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(RouteName::Function(name.into()));
        self
    }

    /// The largest request body in bytes this route takes, in place of the server's limit.
    ///
    /// The server asks its handler for the limit before it reads the body, so the limit can be
    /// larger or smaller than the server's; a longer body is answered with 413 before the route
    /// sees it. A larger limit holds only when the handler served is the
    /// [`Router`](crate::Router), or forwards
    /// [`RequestHandler::body_reading`](crate::RequestHandler::body_reading) to it; a closure
    /// calling [`Router::handle`](crate::Router::handle) reads every body within the server's
    /// limit. The router also holds the body to the limit of the route it picks, or to the
    /// server's for a route without one, so when a middleware changes the path after the server
    /// chose a limit by the path as it arrived, the smaller of the two applies. The body must still arrive within the
    /// [body read timeout](Self::with_body_read_timeout), the server's unless the route has its own. A multipart form for a route
    /// with a form body is read by the router as it arrives, after the middleware has run, so
    /// its 413, 408 or 400 comes from inside the router and passes back through the middleware.
    /// A WebSocket route, with the `websocket` feature, reads no body, so adding one with a
    /// limit fails with `RouteError::WebSocketBodyLimit`.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.body_limit = Some(bytes);
        self
    }

    /// How long a client may take to send this route's body once the request's head is in, in place of the server's [body read timeout](crate::Server::with_body_read_timeout).
    ///
    /// A route taking large files can wait longer for them without the server waiting as long
    /// for every other body, and a route taking small ones can wait less; `None` turns the
    /// timeout off for the route. As with [its body limit](Self::with_body_limit), the server
    /// asks its handler for the timeout by the path as the request arrives, so it holds only when
    /// the handler served is the [`Router`](crate::Router) or forwards
    /// [`RequestHandler::body_reading`](crate::RequestHandler::body_reading) to it, and a
    /// middleware changing the path doesn't change it. A slower body is answered with 408.
    /// Adding the route fails with `RouteError::BodyReadTimeoutOutOfRange` for a timeout of zero
    /// or longer than 365 days, and a WebSocket route, with the `websocket` feature, fails with
    /// `RouteError::WebSocketBodyReadTimeout`.
    #[must_use]
    pub fn with_body_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.body_read_timeout = ReadTimeout::Set(timeout.into());
        self
    }

    /// How much of a query string or form body this route reads, and how much its 422 reports, in place of the router's [`InputLimits`].
    ///
    /// Only the limits set in `limits` are the route's own; each one left unset is the
    /// router's, as [`InputLimits::or`] merges them. A later call replaces an earlier one.
    #[must_use]
    pub fn with_input_limits(mut self, limits: InputLimits) -> Self {
        self.input_limits = limits;
        self
    }

    /// Counts this route's requests against `limit`, answering 429 past it before the route reads its parameters.
    ///
    /// The router checks it once it has matched the route, after the server has read the
    /// body and after the middleware has run; a [`RateLimit`] added as a middleware counts the
    /// same request too, first. A limit given to several routes counts their requests together. A
    /// WebSocket route counts its handshakes. With the `openapi` feature the route's operation
    /// lists the 429. A later call replaces an earlier one.
    #[cfg(feature = "rate-limit")]
    #[must_use]
    pub fn with_rate_limit(mut self, limit: RateLimit) -> Self {
        self.rate_limit = Some(limit);
        self
    }

    /// The message size, pings and idle timeout of this WebSocket route, in place of the router's [`WebSocketLimits`].
    ///
    /// As with [`with_input_limits`](Self::with_input_limits), each limit left unset is the
    /// router's. Only a WebSocket route has them, so adding an HTTP route with them fails with
    /// [`RouteError::WebSocketLimitsOnHttpRoute`](crate::RouteError::WebSocketLimitsOnHttpRoute).
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn with_websocket_limits(mut self, limits: WebSocketLimits) -> Self {
        self.websocket_limits = Some(limits);
        self
    }

    /// The pages a browser may open this WebSocket route from, in place of the router's [`WebSocketOrigins`].
    ///
    /// Unlike limits, the origins are taken whole: the route's replace the router's. Only a
    /// WebSocket route has them, so adding an HTTP route with them fails with
    /// [`RouteError::WebSocketOriginsOnHttpRoute`](crate::RouteError::WebSocketOriginsOnHttpRoute).
    /// Given the `Result` of building them, an error makes adding the route fail with
    /// [`RouteError::InvalidWebSocketOrigin`](crate::RouteError::InvalidWebSocketOrigin).
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn with_websocket_origins(mut self, origins: impl IntoWebSocketOrigins) -> Self {
        self.websocket_origins = Some(origins.into_websocket_origins());
        self
    }

    /// Adds a tag, which groups the operation in the docs.
    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Gives the operation a summary in the docs, in place of the one made from its name.
    #[must_use]
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.docs.summary = Some(summary.into());
        self
    }

    /// Gives the operation a description in the docs, in Markdown.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.docs.description = Some(description.into());
        self
    }

    /// Describes the route's own success, each [`ResponseDescription::success`], in place of `Successful Response`.
    #[must_use]
    pub fn with_response_description(mut self, description: impl Into<String>) -> Self {
        self.docs.response_description = Some(description.into());
        self
    }

    /// Gives the operation this id in the docs, in place of the one made from its name, path and method.
    #[must_use]
    pub fn with_operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.docs.operation_id = Some(operation_id.into());
        self
    }

    /// Marks the operation deprecated in the docs; it is still served.
    #[must_use]
    pub fn deprecated(mut self) -> Self {
        self.docs.deprecated = true;
        self
    }

    /// Leaves the route out of the docs while still serving it.
    #[must_use]
    pub fn excluded_from_schema(mut self) -> Self {
        self.docs.in_schema = false;
        self
    }

    /// Puts `prefix` in front of the path.
    ///
    /// A prefix starts with `/` and does not end with one; any other prefix makes
    /// adding the route fail with [`RouteError::InvalidPrefix`](crate::RouteError::InvalidPrefix).
    #[must_use]
    pub fn with_prefix(mut self, prefix: impl AsRef<str>) -> Self {
        let prefix = prefix.as_ref();
        let valid = prefix.is_empty() || (prefix.starts_with('/') && !prefix.ends_with('/'));
        if !valid && self.invalid_prefix.is_none() {
            self.invalid_prefix = Some(prefix.to_owned());
        }
        self.path.insert_str(0, prefix);
        self
    }

    /// Declares a parameter read from the path, query, headers or cookies.
    #[must_use]
    pub fn parameter(mut self, parameter: Parameter) -> Self {
        self.declarations.parameters.push(parameter);
        self
    }

    /// Refuses a query parameter that nothing the route reads declares, each with `extra_forbidden`.
    ///
    /// Declared by the route or any of its dependencies, it holds for the whole route: a query
    /// parameter is known when the route, a dependency or an API key read from the query declares
    /// its name. Each unknown one fails after the errors of the route's last query parameter, in
    /// the order sent, with its value as sent or, when repeated, the list of its values.
    #[must_use]
    pub fn forbid_unknown_query_parameters(mut self) -> Self {
        self.declarations.unknown_query_parameters = UnknownFields::Forbid;
        self
    }

    /// Declares what the query model named `model`, whose fields are declared as query parameters, does with a query parameter nothing the route reads declares.
    ///
    /// [`UnknownFields::Forbid`] and [`UnknownFields::DecoderForbids`] refuse it, as
    /// [`forbid_unknown_query_parameters`](Self::forbid_unknown_query_parameters) does, and
    /// [`UnknownFields::Ignore`] drops it. [`UnknownFields::NotChosen`] makes adding the route
    /// fail with [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen).
    #[must_use]
    pub fn query_model(mut self, model: impl Into<String>, unknown_fields: UnknownFields) -> Self {
        match unknown_fields {
            UnknownFields::Ignore => self,
            UnknownFields::Forbid | UnknownFields::DecoderForbids => {
                self.forbid_unknown_query_parameters()
            }
            UnknownFields::NotChosen => {
                self.declarations
                    .query_model_not_choosing
                    .get_or_insert_with(|| model.into());
                self
            }
        }
    }

    /// Declares a JSON body validated against `schema`.
    #[must_use]
    pub fn body(self, schema: Schema) -> Self {
        self.declare_body(schema, BodyEncoding::Json(None), BodyPresence::Required)
    }

    /// Declares a JSON body that `decoder` tries first, validated against `schema` only when it gives up.
    #[must_use]
    pub fn body_with_decoder(self, schema: Schema, decoder: impl BodyDecoder) -> Self {
        let encoding = BodyEncoding::Json(Some(Decoder::new(decoder)));
        self.declare_body(schema, encoding, BodyPresence::Required)
    }

    /// Declares a JSON body the request may leave out, validated against `schema` when it is sent.
    ///
    /// An empty body is no body, so the arguments then hold none; a body that is sent is read
    /// as [`body`](Self::body) reads it, so `null` is validated against `schema` like any other
    /// value. A route reading its body as both required and optional fails to be added with
    /// [`RouteError::BodyRequiredAndOptional`](crate::RouteError::BodyRequiredAndOptional).
    #[must_use]
    pub fn optional_body(self, schema: Schema) -> Self {
        self.declare_body(schema, BodyEncoding::Json(None), BodyPresence::Optional)
    }

    /// Declares a JSON body the request may leave out, which `decoder` tries first when it is sent, as [`optional_body`](Self::optional_body) and [`body_with_decoder`](Self::body_with_decoder) describe.
    #[must_use]
    pub fn optional_body_with_decoder(self, schema: Schema, decoder: impl BodyDecoder) -> Self {
        let encoding = BodyEncoding::Json(Some(Decoder::new(decoder)));
        self.declare_body(schema, encoding, BodyPresence::Optional)
    }

    /// Declares a form body, urlencoded or, with the `multipart` feature, multipart, whose fields are those of the object `schema`.
    #[must_use]
    pub fn form_body(self, schema: Schema) -> Self {
        self.declare_body(schema, BodyEncoding::Form, BodyPresence::Required)
    }

    fn declare_body(
        mut self,
        schema: Schema,
        encoding: BodyEncoding,
        presence: BodyPresence,
    ) -> Self {
        self.declarations.body = match self.declarations.body {
            Body::NotDeclared => Body::Declared(schema, encoding, presence),
            Body::Declared(..) | Body::DeclaredTwice => Body::DeclaredTwice,
        };
        self
    }

    /// Adds a response to the docs.
    #[must_use]
    pub fn response(mut self, response: ResponseDescription) -> Self {
        self.responses.push(response);
        self
    }

    /// Lists the route's success at `status`: the responses listed at 200 so far move to it.
    ///
    /// When none was listed, the docs get the route's [success](ResponseDescription::success) at `status` in place of the
    /// default 200, without a body when `status` is sent without one, such as 204.
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.responses = self
            .responses
            .into_iter()
            .map(|response| match response.status() {
                StatusCode::OK => response.with_status(status),
                _ => response,
            })
            .collect();
        if !self
            .responses
            .iter()
            .any(|response| response.status() == status)
        {
            let success = ResponseDescription::success(status);
            let success = if allows_body(status) {
                success.with_schema(Schema::any())
            } else {
                success
            };
            self.responses.insert(0, success);
        }
        self
    }

    /// Lists a security scheme the route requires; a scheme added twice is listed once.
    #[must_use]
    pub fn security(mut self, scheme: SecuritySchemeDescription) -> Self {
        if !self.security.contains(&scheme) {
            self.security.push(scheme);
        }
        self
    }

    /// Adds OAuth2 scopes the route requires, listed in the docs beside each OAuth2 and OpenID Connect scheme of the route.
    ///
    /// A scope already required is not added again.
    ///
    /// ```
    /// use http::Method;
    /// use thermite_core::{RouteDescription, SecuritySchemeDescription};
    ///
    /// let description = RouteDescription::new(Method::GET, "/users/me/items")
    ///     .security(SecuritySchemeDescription::oauth2_password("token"))
    ///     .with_scopes(["me", "items"]);
    /// assert_eq!(description.scopes(), ["me", "items"]);
    /// ```
    #[must_use]
    pub fn with_scopes<Scope: Into<String>>(
        mut self,
        scopes: impl IntoIterator<Item = Scope>,
    ) -> Self {
        for scope in scopes {
            let scope = scope.into();
            if !self.scopes.contains(&scope) {
                self.scopes.push(scope);
            }
        }
        self
    }

    /// Adds OAuth2 scopes ahead of those required so far, like those of a router around the route.
    #[must_use]
    pub fn with_scopes_first<Scope: Into<String>>(
        mut self,
        scopes: impl IntoIterator<Item = Scope>,
    ) -> Self {
        let declared = mem::take(&mut self.scopes);
        self = self.with_scopes(scopes);
        self.with_scopes(declared)
    }

    /// The OAuth2 scopes the route requires, the outermost router's first.
    #[must_use]
    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    /// Declares what a dependency reads, as a group of its own.
    ///
    /// `describe` declares into an empty description; its responses, schemes and scopes become the route's.
    #[must_use]
    pub fn dependency(self, describe: impl FnOnce(Self) -> Self) -> Self {
        self.add_dependencies([describe], Placed::Last)
    }

    /// Declares what dependencies read, each a group of its own, in order ahead of everything declared so far, as a router's dependencies are.
    ///
    /// Their parameters and schemes come first in the docs, in the order given; their responses
    /// come after the route's, in the same order.
    #[must_use]
    pub fn dependencies_first<Describe: FnOnce(Self) -> Self>(
        self,
        describes: impl IntoIterator<Item = Describe>,
    ) -> Self {
        self.add_dependencies(describes, Placed::First)
    }

    fn add_dependencies<Describe: FnOnce(Self) -> Self>(
        mut self,
        describes: impl IntoIterator<Item = Describe>,
        placed: Placed,
    ) -> Self {
        let mut groups = Vec::new();
        let mut schemes = Vec::new();
        let mut scopes = Vec::new();
        for describe in describes {
            let dependency = describe(Self::new(self.method.clone(), self.path.clone()));
            groups.push(dependency.declarations);
            self.responses.extend(dependency.responses);
            schemes.extend(dependency.security);
            scopes.extend(dependency.scopes);
        }
        match placed {
            Placed::Last => {
                self.declarations.dependencies.extend(groups);
                schemes
                    .into_iter()
                    .fold(self, Self::security)
                    .with_scopes(scopes)
            }
            Placed::First => {
                self.declarations.dependencies.splice(0..0, groups);
                let declared = mem::take(&mut self.security);
                schemes
                    .into_iter()
                    .chain(declared)
                    .fold(self, Self::security)
                    .with_scopes_first(scopes)
            }
        }
    }

    /// The route's method.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The route's path, prefix included.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn name(&self) -> Option<&RouteName> {
        self.name.as_ref()
    }

    #[cfg(feature = "openapi")]
    pub(crate) fn tags(&self) -> &[String] {
        &self.tags
    }

    #[cfg(feature = "openapi")]
    pub(crate) fn docs(&self) -> &OperationDocs {
        &self.docs
    }

    pub(crate) fn body_limit(&self) -> Option<usize> {
        self.body_limit
    }

    pub(crate) fn body_read_timeout(&self) -> ReadTimeout {
        self.body_read_timeout
    }

    pub(crate) fn input_limits(&self) -> InputLimits {
        self.input_limits
    }

    #[cfg(feature = "rate-limit")]
    pub(crate) fn rate_limit(&self) -> Option<&RateLimit> {
        self.rate_limit.as_ref()
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn websocket_limits(&self) -> Option<WebSocketLimits> {
        self.websocket_limits
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn has_websocket_origins(&self) -> bool {
        self.websocket_origins.is_some()
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn take_websocket_origins(
        &mut self,
    ) -> Option<Result<WebSocketOrigins, InvalidOrigin>> {
        self.websocket_origins.take()
    }

    pub(crate) fn invalid_prefix(&self) -> Option<&str> {
        self.invalid_prefix.as_deref()
    }

    pub(crate) fn into_parts(self) -> DescriptionParts {
        DescriptionParts {
            declarations: self.declarations,
            responses: self.responses,
            security: self.security,
            #[cfg(feature = "openapi")]
            scopes: self.scopes,
        }
    }
}

/// Where in a request a parameter is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParameterLocation {
    /// A `{name}` segment of the path.
    Path,
    /// The query string.
    Query,
    /// A header, matched without regard to case.
    Header,
    /// A cookie.
    Cookie,
}

impl ParameterLocation {
    // errors are reported and parameters listed by location in this order, whatever the declaration order
    pub(crate) fn rank(self) -> u8 {
        match self {
            Self::Path => 0,
            Self::Query => 1,
            Self::Header => 2,
            Self::Cookie => 3,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }
}

impl fmt::Display for ParameterLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A parameter a route reads: where from, its name and its schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    location: ParameterLocation,
    field: Field,
    // parsed once for lookups and duplicate checks; None for other locations and for invalid names
    header_name: Option<HeaderName>,
}

impl Parameter {
    /// A parameter read from `location`, named and typed by `field`.
    #[must_use]
    pub fn new(location: ParameterLocation, field: Field) -> Self {
        let header_name = match location {
            ParameterLocation::Header => HeaderName::from_bytes(field.name().as_bytes()).ok(),
            _ => None,
        };
        Self {
            location,
            field,
            header_name,
        }
    }

    /// A required path parameter.
    #[must_use]
    pub fn path(name: impl Into<String>, schema: Schema) -> Self {
        Self::new(ParameterLocation::Path, Field::new(name, schema))
    }

    /// A required query parameter.
    #[must_use]
    pub fn query(name: impl Into<String>, schema: Schema) -> Self {
        Self::new(ParameterLocation::Query, Field::new(name, schema))
    }

    /// A required header parameter.
    ///
    /// The name matches without regard to case, but errors report it as declared.
    #[must_use]
    pub fn header(name: impl Into<String>, schema: Schema) -> Self {
        Self::new(ParameterLocation::Header, Field::new(name, schema))
    }

    /// A required cookie parameter.
    #[must_use]
    pub fn cookie(name: impl Into<String>, schema: Schema) -> Self {
        Self::new(ParameterLocation::Cookie, Field::new(name, schema))
    }

    /// Makes the parameter optional, like `q: str | None = None`; together with a default, as [`Field::optional`] describes.
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.field = self.field.optional();
        self
    }

    /// Gives the parameter a default, used when the request leaves it out.
    ///
    /// The default must be valid for the parameter's schema, or null for one that is also
    /// [`optional`](Self::optional), as [`Field::with_default`] describes.
    #[must_use]
    pub fn with_default(mut self, value: impl Into<Value>) -> Self {
        self.field = self.field.with_default(value);
        self
    }

    pub(crate) fn location(&self) -> ParameterLocation {
        self.location
    }

    pub(crate) fn field(&self) -> &Field {
        &self.field
    }

    pub(crate) fn header_name(&self) -> Option<&HeaderName> {
        self.header_name.as_ref()
    }

    // a parsed header name is lowercase, so two header parameters clash when their names differ only in case
    pub(crate) fn declared_name(&self) -> &str {
        self.header_name
            .as_ref()
            .map_or(self.field.name(), HeaderName::as_str)
    }

    pub(crate) fn declares_the_same_as(&self, other: &Parameter) -> bool {
        self.location == other.location
            && self.declared_name() == other.declared_name()
            && self.field.matches_ignoring_name(&other.field)
    }
}

// how a route got its name, which decides whether another route may share it
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RouteName {
    Given(String),
    Function(String),
}

impl RouteName {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Given(name) | Self::Function(name) => name,
        }
    }
}
