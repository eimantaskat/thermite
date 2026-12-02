mod check;
mod extract;
#[cfg(feature = "static-files")]
mod mount;
mod path;
mod table;
mod urls;

use std::borrow::Cow;
use std::future::Future;
use std::panic::resume_unwind;
#[cfg(feature = "static-files")]
use std::path::PathBuf;
use std::sync::Arc;

use http::header::ALLOW;
use http::{HeaderValue, Method, StatusCode};

use crate::arguments::Arguments;
use crate::connection::Protocol;
use crate::description::RouteDescription;
#[cfg(feature = "openapi")]
use crate::description::{BodyEncoding, OperationDocs, Parameter, ResponseDescription};
use crate::handler::{Endpoint, Request, RequestHandler, Response, RouteHandler};
use crate::http_error::HttpError;
use crate::parse::{InputError, InputLimits, TextPart, check_single_headers};
use crate::response::internal_server_error;
use crate::route_error::RouteError;
#[cfg(feature = "openapi")]
use crate::schema::Schema;
#[cfg(feature = "openapi")]
use crate::security::SecuritySchemeDescription;
#[cfg(feature = "static-files")]
use crate::static_files::{self, StaticFiles};
use crate::validation::validation_failed;
use crate::websocket::{
    AcceptKey, BoxedWebSocketHandler, LONGEST_TIMEOUT, SHORTEST_TIMEOUT, WebSocketHandler,
    WebSocketLimits, WebSocketOrigins, check_handshake, is_handshake, is_handshake_head, open,
    refusal,
};
use check::{Checked, Inputs, check_description};
use extract::{BodyRejection, ReadBody, content, extract_arguments, read_body, read_query};
#[cfg(feature = "static-files")]
use mount::Mount;
use path::{PathPattern, decode_segments};
use table::{Lookup, RouteTable};
pub use urls::{RouteUrls, UrlForError};

/// The routes of an app: it checks each route's description as it is added, and answers requests.
///
/// It validates each request against the matched route's description, answering 422 when it
/// fails, and 404 or 405 when no route matches.
#[derive(Debug)]
pub struct Router {
    routes: RouteTable<Route>,
    // like Starlette, a WebSocket route answers only handshakes, which no other route answers
    websockets: RouteTable<WebSocketRoute>,
    // the deepest first, so a mount inside another answers for its own paths
    #[cfg(feature = "static-files")]
    mounts: Vec<Mount>,
    limits: InputLimits,
    websocket_limits: WebSocketLimits,
    websocket_origins: WebSocketOrigins,
    // so a router whose routes all keep the server's body limit looks nothing up for it
    has_body_limits: bool,
}

// a body this large takes long enough to read that the other requests on its worker would wait for it
const LARGE_BODY: usize = 64 * 1024;

struct Route {
    name: Option<String>,
    // shared with the thread that reads a large body
    inputs: Arc<Inputs>,
    body_limit: Option<usize>,
    input_limits: Resolved<InputLimits>,
    #[cfg(feature = "openapi")]
    documented: Documented,
    endpoint: Box<dyn Endpoint>,
}

// what only the docs show of a route
#[cfg(feature = "openapi")]
struct Documented {
    tags: Vec<String>,
    docs: OperationDocs,
    responses: Vec<ResponseDescription>,
    security: Vec<SecuritySchemeDescription>,
    scopes: Vec<String>,
}

// a set of limits a route takes field by field from its router where it sets none of its own
trait Limits: Copy {
    fn or(self, router: Self) -> Self;
}

impl Limits for InputLimits {
    fn or(self, router: Self) -> Self {
        InputLimits::or(self, router)
    }
}

impl Limits for WebSocketLimits {
    fn or(self, router: Self) -> Self {
        WebSocketLimits::or(self, router)
    }
}

// resolved whenever the router's limits change, so a request reads one set
struct Resolved<T> {
    own: T,
    resolved: T,
}

impl<T: Limits> Resolved<T> {
    fn new(own: T, router: T) -> Self {
        Self {
            own,
            resolved: own.or(router),
        }
    }

    fn resolve(&mut self, router: T) {
        self.resolved = self.own.or(router);
    }
}

struct WebSocketRoute {
    name: Option<String>,
    inputs: Inputs,
    input_limits: Resolved<InputLimits>,
    websocket_limits: Resolved<WebSocketLimits>,
    // the router's when the route has none of its own
    websocket_origins: Option<WebSocketOrigins>,
    // the handler's future outlives the request once the connection is upgraded
    handler: Arc<dyn BoxedWebSocketHandler>,
}

// what the docs show of a route
#[cfg(feature = "openapi")]
pub(crate) struct Operation<'router> {
    pub(crate) method: &'router Method,
    pub(crate) path: &'router str,
    pub(crate) name: Option<&'router str>,
    pub(crate) tags: &'router [String],
    pub(crate) docs: &'router OperationDocs,
    pub(crate) parameters: &'router [Parameter],
    pub(crate) body: Option<(&'router Schema, &'router BodyEncoding)>,
    pub(crate) responses: &'router [ResponseDescription],
    pub(crate) security: &'router [SecuritySchemeDescription],
    pub(crate) scopes: &'router [String],
}

enum Dispatch<'router> {
    Endpoint(&'router dyn Endpoint, Arguments),
    WebSocket(
        &'router Arc<dyn BoxedWebSocketHandler>,
        Arguments,
        AcceptKey,
        &'router WebSocketLimits,
    ),
    #[cfg(feature = "static-files")]
    Files(&'router Arc<StaticFiles>, Option<PathBuf>),
    // 404, 405 or 422, answered without calling a handler
    Respond(Response),
}

impl Default for Router {
    fn default() -> Self {
        Self {
            routes: RouteTable::new(),
            websockets: RouteTable::new(),
            #[cfg(feature = "static-files")]
            mounts: Vec::new(),
            limits: InputLimits::default(),
            websocket_limits: WebSocketLimits::default(),
            websocket_origins: WebSocketOrigins::default(),
            has_body_limits: false,
        }
    }
}

impl Router {
    /// A router with no routes.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets how much of a query string or form body is read before a request is refused, and how much of it a 422 reports, for every route.
    ///
    /// A route with [its own](RouteDescription::with_input_limits) limits keeps those, and takes
    /// the rest from these, whether it was added before or after.
    pub fn set_input_limits(&mut self, limits: InputLimits) {
        self.limits = limits;
        for route in self.routes.values_mut() {
            route.input_limits.resolve(limits);
        }
        for route in self.websockets.values_mut() {
            route.input_limits.resolve(limits);
        }
    }

    /// Sets the message size, pings and idle timeout of every WebSocket route.
    ///
    /// A route with [its own](RouteDescription::with_websocket_limits) limits keeps those, and
    /// takes the rest from these, whether it was added before or after.
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::WebSocketTimeoutOutOfRange`] for a timeout of zero or over a year,
    /// leaving the router's limits as they were.
    pub fn set_websocket_limits(&mut self, limits: WebSocketLimits) -> Result<(), RouteError> {
        limits.check()?;
        self.websocket_limits = limits;
        for route in self.websockets.values_mut() {
            route.websocket_limits.resolve(limits);
        }
        Ok(())
    }

    /// Sets the pages a browser may open every WebSocket route from, the same origin by default.
    ///
    /// A route with [its own](RouteDescription::with_websocket_origins) origins keeps those,
    /// whether it was added before or after.
    pub fn set_websocket_origins(&mut self, origins: WebSocketOrigins) {
        self.websocket_origins = origins;
    }

    /// Adds a route answered by `handler`.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the description is invalid or the route matches the same
    /// requests as one already added; the router is then left as it was.
    pub fn route(
        &mut self,
        mut description: RouteDescription,
        handler: impl RouteHandler,
    ) -> Result<(), RouteError> {
        let pattern = parse_path(&description)?;
        let method = description.method().clone();
        let name = description.name().map(str::to_owned);
        #[cfg(feature = "openapi")]
        let (tags, docs) = (description.tags().to_vec(), description.docs().clone());
        let body_limit = description.body_limit();
        if description.websocket_limits().is_some() {
            return Err(RouteError::WebSocketLimitsOnHttpRoute {
                method,
                path: description.path().to_owned(),
            });
        }
        if description.take_websocket_origins().is_some() {
            return Err(RouteError::WebSocketOriginsOnHttpRoute {
                method,
                path: description.path().to_owned(),
            });
        }
        let input_limits = Resolved::new(description.input_limits(), self.limits);
        let Checked {
            inputs,
            #[cfg(feature = "openapi")]
            responses,
            #[cfg(feature = "openapi")]
            security,
            #[cfg(feature = "openapi")]
            scopes,
        } = check_description(description, &pattern)?;
        self.routes.insert(
            method,
            pattern,
            Route {
                name,
                inputs: Arc::new(inputs),
                body_limit,
                input_limits,
                #[cfg(feature = "openapi")]
                documented: Documented {
                    tags,
                    docs,
                    responses,
                    security,
                    scopes,
                },
                endpoint: Box::new(handler),
            },
        )?;
        self.has_body_limits |= body_limit.is_some();
        Ok(())
    }

    /// Adds a WebSocket route answered by `handler`, whose parameters are read from the handshake.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the description is invalid, its method is not GET, it
    /// declares a body or a body limit, a timeout of its [`WebSocketLimits`] is out of range, or
    /// it matches the same handshakes as a WebSocket route already added.
    pub fn websocket(
        &mut self,
        mut description: RouteDescription,
        handler: impl WebSocketHandler,
    ) -> Result<(), RouteError> {
        let pattern = parse_path(&description)?;
        let path = description.path().to_owned();
        let name = description.name().map(str::to_owned);
        if description.method() != Method::GET {
            return Err(RouteError::WebSocketMethod {
                method: description.method().clone(),
                path,
            });
        }
        if description.body_limit().is_some() {
            return Err(RouteError::WebSocketBodyLimit { path });
        }
        let input_limits = Resolved::new(description.input_limits(), self.limits);
        let websocket_limits = Resolved::new(
            description.websocket_limits().unwrap_or_default(),
            self.websocket_limits,
        );
        check_websocket_limits(&websocket_limits.resolved, Some(&path))?;
        let websocket_origins = description.take_websocket_origins();
        let Checked { inputs, .. } = check_description(description, &pattern)?;
        if inputs.body.is_some() {
            return Err(RouteError::WebSocketBody { path });
        }
        self.websockets.insert(
            Method::GET,
            pattern,
            WebSocketRoute {
                name,
                inputs,
                input_limits,
                websocket_limits,
                websocket_origins,
                handler: Arc::new(handler),
            },
        )
    }

    /// Serves `files` under `path`, for the paths below it that no route matches, as a Starlette mount after its routes would.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the path is invalid or already mounted.
    #[cfg(feature = "static-files")]
    pub fn mount(&mut self, path: impl Into<String>, files: StaticFiles) -> Result<(), RouteError> {
        let mount = Mount::new(path.into(), files)?;
        if self
            .mounts
            .iter()
            .any(|existing| existing.has_segments_of(&mount))
        {
            return Err(RouteError::MountConflict {
                path: mount.path().to_owned(),
            });
        }
        let index = self
            .mounts
            .partition_point(|existing| existing.depth() >= mount.depth());
        self.mounts.insert(index, mount);
        Ok(())
    }

    /// The paths of the named routes, which build a route's URL from its name.
    ///
    /// The HTTP routes come first, in the order added, then the WebSocket routes.
    #[must_use]
    pub fn urls(&self) -> RouteUrls {
        let routes = self.routes.iter().filter_map(|(_, pattern, route)| {
            Some((route.name.as_deref()?, pattern, Protocol::Http))
        });
        let websockets = self.websockets.iter().filter_map(|(_, pattern, route)| {
            Some((route.name.as_deref()?, pattern, Protocol::WebSocket))
        });
        RouteUrls::new(routes.chain(websockets))
    }

    #[cfg(feature = "openapi")]
    pub(crate) fn operations(&self) -> Vec<Operation<'_>> {
        self.routes
            .iter()
            .map(|(method, pattern, route)| Operation {
                method,
                path: pattern.as_str(),
                name: route.name.as_deref(),
                tags: &route.documented.tags,
                docs: &route.documented.docs,
                parameters: &route.inputs.parameters,
                body: route
                    .inputs
                    .body
                    .as_ref()
                    .map(|schema| (schema, &route.inputs.encoding)),
                responses: &route.documented.responses,
                security: &route.documented.security,
                scopes: &route.documented.scopes,
            })
            .collect()
    }

    async fn dispatch(&self, request: &Request) -> Dispatch<'_> {
        if let Err(error) = check_single_headers(request.headers()) {
            return Dispatch::Respond(malformed(error));
        }
        let segments = match decode_segments(request.uri().path()) {
            Ok(segments) => segments,
            Err(error) => {
                return Dispatch::Respond(malformed(InputError::encoding(error, TextPart::Path)));
            }
        };
        if is_handshake(request) {
            return self.dispatch_websocket(request, &segments);
        }
        match self.routes.lookup(request.method(), &segments) {
            Lookup::Found {
                value: route,
                parameters,
            } => {
                let limits = &route.input_limits.resolved;
                // a query past its limit is refused before a body is read
                let query = match read_query(&route.inputs, request, limits) {
                    Ok(query) => query,
                    Err(error) => return Dispatch::Respond(malformed(error)),
                };
                let body = match read_request_body(&route.inputs, request, limits).await {
                    Some(Ok(body)) => body,
                    Some(Err(BodyRejection::Invalid(errors))) => {
                        return Dispatch::Respond(validation_failed(errors, limits.error_limit()));
                    }
                    Some(Err(BodyRejection::Malformed(error))) => {
                        return Dispatch::Respond(malformed(error));
                    }
                    None => return Dispatch::Respond(internal_server_error()),
                };
                match extract_arguments(&route.inputs, &parameters, &query, request, body, limits) {
                    Ok(arguments) => Dispatch::Endpoint(route.endpoint.as_ref(), arguments),
                    Err(errors) => {
                        Dispatch::Respond(validation_failed(errors, limits.error_limit()))
                    }
                }
            }
            #[cfg(feature = "static-files")]
            Lookup::MethodNotAllowed { allowed } => self
                .dispatch_files(&segments)
                .unwrap_or_else(|| Dispatch::Respond(method_not_allowed(&allowed))),
            #[cfg(feature = "static-files")]
            Lookup::NotFound => self
                .dispatch_files(&segments)
                .unwrap_or_else(|| Dispatch::Respond(not_found())),
            #[cfg(not(feature = "static-files"))]
            Lookup::MethodNotAllowed { allowed } => Dispatch::Respond(method_not_allowed(&allowed)),
            #[cfg(not(feature = "static-files"))]
            Lookup::NotFound => Dispatch::Respond(not_found()),
        }
    }

    #[cfg(feature = "static-files")]
    fn dispatch_files(&self, segments: &[Cow<'_, str>]) -> Option<Dispatch<'_>> {
        self.mounts
            .iter()
            .find_map(|mount| mount.find(segments))
            .map(|(files, relative)| Dispatch::Files(files, relative))
    }

    // whatever keeps a routed WebSocket from being accepted answers 403, as uvicorn does
    fn dispatch_websocket(&self, request: &Request, segments: &[Cow<'_, str>]) -> Dispatch<'_> {
        let key = match check_handshake(request) {
            Ok(key) => key,
            Err(invalid) => return Dispatch::Respond(invalid.into_response()),
        };
        match self.websockets.lookup(request.method(), segments) {
            Lookup::Found {
                value: route,
                parameters,
            } => {
                let origins = route
                    .websocket_origins
                    .as_ref()
                    .unwrap_or(&self.websocket_origins);
                if let Err(status) = origins.check(request.headers()) {
                    return Dispatch::Respond(refusal(status));
                }
                let limits = &route.input_limits.resolved;
                let arguments = read_query(&route.inputs, request, limits)
                    .ok()
                    .and_then(|query| {
                        extract_arguments(
                            &route.inputs,
                            &parameters,
                            &query,
                            request,
                            ReadBody::default(),
                            limits,
                        )
                        .ok()
                    });
                match arguments {
                    Some(arguments) => Dispatch::WebSocket(
                        &route.handler,
                        arguments,
                        key,
                        &route.websocket_limits.resolved,
                    ),
                    // FastAPI closes with 1008 before accepting, which uvicorn answers with 403
                    None => Dispatch::Respond(refusal(StatusCode::FORBIDDEN)),
                }
            }
            Lookup::MethodNotAllowed { .. } | Lookup::NotFound => {
                Dispatch::Respond(refusal(StatusCode::FORBIDDEN))
            }
        }
    }

    /// The body limit of the route `head` matches, when that route has [its own](RouteDescription::with_body_limit).
    ///
    /// A server asks before it reads the body, so `None`, for a request matching no such route,
    /// leaves the server's limit. A WebSocket handshake always gets `None`.
    #[must_use]
    pub fn body_limit(&self, head: &http::request::Parts) -> Option<usize> {
        if !self.has_body_limits || is_handshake_head(&head.method, &head.headers) {
            return None;
        }
        let Ok(segments) = decode_segments(head.uri.path()) else {
            return None;
        };
        match self.routes.lookup(&head.method, &segments) {
            Lookup::Found { value: route, .. } => route.body_limit,
            Lookup::MethodNotAllowed { .. } | Lookup::NotFound => None,
        }
    }

    /// Answers `request` with the route it matches.
    // the signature promises Send, which an async fn would leave to inference
    pub fn handle(&self, request: Request) -> impl Future<Output = Response> + Send + '_ {
        self.respond(request)
    }

    async fn respond(&self, request: Request) -> Response {
        match self.dispatch(&request).await {
            Dispatch::Endpoint(endpoint, arguments) => {
                endpoint.call_boxed(request, arguments).await
            }
            Dispatch::WebSocket(handler, arguments, key, limits) => {
                open(handler, request, arguments, key, *limits).await
            }
            #[cfg(feature = "static-files")]
            Dispatch::Files(files, relative) => {
                static_files::respond(files, &request, relative).await
            }
            Dispatch::Respond(response) => response,
        }
    }
}

impl RequestHandler for Router {
    fn call(self: &Arc<Self>, request: Request) -> impl Future<Output = Response> + Send + 'static {
        let router = Arc::clone(self);
        async move { router.handle(request).await }
    }

    fn body_limit(&self, head: &http::request::Parts) -> Option<usize> {
        Router::body_limit(self, head)
    }
}

// None when the runtime shut down before the body was read
async fn read_request_body(
    inputs: &Arc<Inputs>,
    request: &Request,
    limits: &InputLimits,
) -> Option<Result<ReadBody, BodyRejection>> {
    let content = content(request);
    if inputs.body.is_none() || request.body().len() < LARGE_BODY {
        return Some(read_body(inputs, request.body(), &content, limits));
    }
    let limits = *limits;
    let inputs = Arc::clone(inputs);
    let body = request.body().clone();
    match tokio::task::spawn_blocking(move || read_body(&inputs, &body, &content, &limits)).await {
        Ok(read) => Some(read),
        // a decoder that panicked fails the request as it would have on the worker
        Err(error) => match error.try_into_panic() {
            Ok(payload) => resume_unwind(payload),
            Err(_cancelled) => None,
        },
    }
}

fn not_found() -> Response {
    HttpError::new(StatusCode::NOT_FOUND, "Not Found").into_response()
}

fn malformed(error: InputError) -> Response {
    HttpError::new(error.status(), error.to_string()).into_response()
}

impl WebSocketLimits {
    /// Checks the limits as a route, router or app does when it is given them, for a front-end that holds them before then.
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::WebSocketTimeoutOutOfRange`], with no path, for a timeout of zero
    /// or over a year.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite_core::WebSocketLimits;
    ///
    /// assert!(WebSocketLimits::default().check().is_ok());
    /// assert!(WebSocketLimits::default().with_ping_interval(Duration::ZERO).check().is_err());
    /// ```
    pub fn check(&self) -> Result<(), RouteError> {
        check_websocket_limits(self, None)
    }
}

fn check_websocket_limits(limits: &WebSocketLimits, path: Option<&str>) -> Result<(), RouteError> {
    match limits.out_of_range() {
        None => Ok(()),
        Some((setting, timeout)) => Err(RouteError::WebSocketTimeoutOutOfRange {
            path: path.map(str::to_owned),
            setting,
            timeout,
            shortest: SHORTEST_TIMEOUT,
            longest: LONGEST_TIMEOUT,
        }),
    }
}

fn parse_path(description: &RouteDescription) -> Result<PathPattern, RouteError> {
    if let Some(prefix) = description.invalid_prefix() {
        return Err(RouteError::InvalidPrefix {
            prefix: prefix.to_owned(),
            path: description.path().to_owned(),
        });
    }
    PathPattern::parse(description.path())
}

fn method_not_allowed(allowed: &[Method]) -> Response {
    let mut error = HttpError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
    let allowed = allowed
        .iter()
        .map(Method::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    // method names are HTTP tokens, so this always succeeds
    if let Ok(value) = HeaderValue::from_str(&allowed) {
        error = error.with_header(ALLOW, value);
    }
    error.into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {

    use super::*;
    use crate::security::{ApiKeyLocation, SecuritySchemeDescription};

    // a router with these routes and nothing else set, its mounts and file limits listed only with their features
    fn unchanged_router_with(listed: &str) -> String {
        let mounts = if cfg!(feature = "static-files") {
            "mounts: [], "
        } else {
            ""
        };
        let limits = if cfg!(feature = "multipart") {
            "InputLimits { query_parameters: None, form_fields: None, files: None, field_size: None, file_size: None, errors: None, error_input_size: None }"
        } else {
            "InputLimits { query_parameters: None, form_fields: None, field_size: None, errors: None, error_input_size: None }"
        };
        format!(
            "Router {{ routes: [{listed}], websockets: [], {mounts}limits: {limits}, \
             websocket_limits: WebSocketLimits {{ message_size: None, ping_interval: Unset, ping_timeout: Unset, idle_timeout: Unset, unread_timeout: Unset }}, \
             websocket_origins: WebSocketOrigins(Only {{ same_origin: Allowed, listed: [] }}), \
             has_body_limits: false }}"
        )
    }

    #[test]
    fn debug_output_lists_the_routes() {
        let mut router = Router::new();
        router
            .route(
                RouteDescription::new(Method::POST, "/items"),
                |_request: Request, _arguments: Arguments| async { Response::default() },
            )
            .unwrap();

        assert_eq!(format!("{router:?}"), unchanged_router_with("POST /items"));
    }

    #[test]
    fn refuses_an_api_key_read_from_an_invalid_header_name() {
        let mut router = Router::new();
        let description = RouteDescription::new(Method::GET, "/items").security(
            SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x key"),
        );

        let outcome = router.route(description, |_: Request, _: Arguments| async {
            Response::default()
        });

        assert_eq!(
            outcome,
            Err(RouteError::InvalidApiKeyHeader {
                path: "/items".to_owned(),
                name: "x key".to_owned()
            })
        );
        assert_eq!(format!("{router:?}"), unchanged_router_with(""));
    }

    #[test]
    fn refuses_a_basic_realm_that_cannot_go_in_a_header() {
        let mut router = Router::new();
        let description = RouteDescription::new(Method::GET, "/admin")
            .security(SecuritySchemeDescription::http_basic_with_realm("a\nb"));

        let outcome = router.route(description, |_: Request, _: Arguments| async {
            Response::default()
        });

        let error = outcome.unwrap_err();
        assert_eq!(
            error,
            RouteError::InvalidRealm {
                path: "/admin".to_owned(),
                realm: "a\nb".to_owned()
            }
        );
        assert_eq!(
            error.to_string(),
            r#"the basic authentication of `/admin` is in the realm "a\nb", which can't go in a header"#
        );
    }
}
