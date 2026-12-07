mod check;
mod extract;
#[cfg(feature = "static-files")]
mod mount;
mod path;
mod table;
mod urls;
#[cfg(feature = "websocket")]
mod websocket;

#[cfg(feature = "static-files")]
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
use crate::description::{
    BodyEncoding, BodyPresence, OperationDocs, Parameter, ResponseDescription,
};
use crate::handler::{Endpoint, Request, RequestHandler, Response, RouteHandler};
use crate::handshake::{is_handshake, is_handshake_head};
#[cfg(not(feature = "websocket"))]
use crate::handshake::{refusal, valid_key};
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
#[cfg(feature = "websocket")]
use crate::websocket::{AcceptKey, BoxedWebSocketHandler, WebSocketLimits, WebSocketOrigins, open};
use check::{Checked, Inputs, check_description};
use extract::{BodyRejection, ReadBody, content, extract_arguments, read_body, read_query};
#[cfg(feature = "static-files")]
use mount::Mount;
use path::{PathPattern, decode_segments};
use table::{Lookup, RouteTable};
pub use urls::{RouteUrls, UrlForError};
#[cfg(feature = "websocket")]
use websocket::WebSocketRoute;

/// The routes of an app: it checks each route's description as it is added, and answers requests.
///
/// It validates each request against the matched route's description, answering 422 when it
/// fails, and 404 or 405 when no route matches.
#[derive(Debug)]
pub struct Router {
    routes: RouteTable<Route>,
    // like Starlette, a WebSocket route answers only handshakes, which no other route answers
    #[cfg(feature = "websocket")]
    websockets: RouteTable<WebSocketRoute>,
    // the deepest first, so a mount inside another answers for its own paths
    #[cfg(feature = "static-files")]
    mounts: Vec<Mount>,
    limits: InputLimits,
    #[cfg(feature = "websocket")]
    websocket_limits: WebSocketLimits,
    #[cfg(feature = "websocket")]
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

// what the docs show of a route
#[cfg(feature = "openapi")]
pub(crate) struct Operation<'router> {
    pub(crate) method: &'router Method,
    pub(crate) path: &'router str,
    pub(crate) name: Option<&'router str>,
    pub(crate) tags: &'router [String],
    pub(crate) docs: &'router OperationDocs,
    pub(crate) parameters: &'router [Parameter],
    pub(crate) body: Option<(&'router Schema, &'router BodyEncoding, BodyPresence)>,
    pub(crate) responses: &'router [ResponseDescription],
    pub(crate) security: &'router [SecuritySchemeDescription],
    pub(crate) scopes: &'router [String],
}

enum Dispatch<'router> {
    Endpoint(&'router dyn Endpoint, Arguments),
    #[cfg(feature = "websocket")]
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
            #[cfg(feature = "websocket")]
            websockets: RouteTable::new(),
            #[cfg(feature = "static-files")]
            mounts: Vec::new(),
            limits: InputLimits::default(),
            #[cfg(feature = "websocket")]
            websocket_limits: WebSocketLimits::default(),
            #[cfg(feature = "websocket")]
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
        #[cfg(feature = "websocket")]
        for route in self.websockets.values_mut() {
            route.input_limits.resolve(limits);
        }
    }

    /// Adds a route answered by `handler`.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the description is invalid or the route matches the same
    /// requests as one already added; the router is then left as it was.
    pub fn route(
        &mut self,
        description: RouteDescription,
        handler: impl RouteHandler,
    ) -> Result<(), RouteError> {
        let pattern = parse_path(&description)?;
        let method = description.method().clone();
        let name = description.name().map(str::to_owned);
        #[cfg(feature = "openapi")]
        let (tags, docs) = (description.tags().to_vec(), description.docs().clone());
        let body_limit = description.body_limit();
        #[cfg(feature = "websocket")]
        websocket::refuse_websocket_settings(&description)?;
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
        #[cfg(feature = "websocket")]
        let routes = routes.chain(self.websockets.iter().filter_map(|(_, pattern, route)| {
            Some((route.name.as_deref()?, pattern, Protocol::WebSocket))
        }));
        RouteUrls::new(routes)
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
                    .map(|schema| (schema, &route.inputs.encoding, route.inputs.body_presence)),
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
            #[cfg(feature = "websocket")]
            return self.dispatch_websocket(request, &segments);
            // without WebSocket routes, every valid handshake is one no route takes
            #[cfg(not(feature = "websocket"))]
            return Dispatch::Respond(match valid_key(request) {
                Ok(_) => refusal(StatusCode::FORBIDDEN),
                Err(invalid) => invalid.into_response(),
            });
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
            #[cfg(feature = "websocket")]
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

    // a router with these routes and nothing else set, its mounts, file limits and WebSocket parts listed only with their features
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
        let (websockets, websocket_settings) = if cfg!(feature = "websocket") {
            (
                "websockets: [], ",
                "websocket_limits: WebSocketLimits { message_size: None, ping_interval: Unset, ping_timeout: Unset, idle_timeout: Unset, unread_timeout: Unset }, \
                 websocket_origins: WebSocketOrigins(Only { same_origin: Allowed, listed: [] }), ",
            )
        } else {
            ("", "")
        };
        format!(
            "Router {{ routes: [{listed}], {websockets}{mounts}limits: {limits}, \
             {websocket_settings}has_body_limits: false }}"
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
