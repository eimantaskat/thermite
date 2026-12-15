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
#[cfg(feature = "multipart")]
use std::error::Error;
use std::future::Future;
#[cfg(any(feature = "static-files", feature = "multipart"))]
use std::path::PathBuf;
use std::sync::Arc;

use http::header::ALLOW;
use http::{HeaderValue, Method, StatusCode};

use crate::arguments::Arguments;
use crate::connection::Protocol;
#[cfg(any(feature = "openapi", feature = "multipart"))]
use crate::description::BodyEncoding;
#[cfg(feature = "openapi")]
use crate::description::{BodyPresence, OperationDocs, Parameter, ResponseDescription};
use crate::description::{RouteDescription, RouteName};
use crate::handler::{Endpoint, Request, RequestHandler, Response, RouteHandler};
use crate::handshake::{is_handshake, is_handshake_head};
#[cfg(not(feature = "websocket"))]
use crate::handshake::{refusal, valid_key};
use crate::http_error::HttpError;
use crate::parse::{InputError, InputLimits, TextPart, check_single_headers};
#[cfg(feature = "rate-limit")]
use crate::rate_limit::RateLimit;
#[cfg(feature = "multipart")]
use crate::request_body::UnreadBody;
use crate::request_body::{BodyReading, BodyRefusal, ReadTimeout, ServerBodyLimit};
use crate::response::body_refused;
use crate::response::internal_server_error;
use crate::route_error::RouteError;
#[cfg(feature = "openapi")]
use crate::schema::Schema;
#[cfg(feature = "openapi")]
use crate::security::SecuritySchemeDescription;
#[cfg(feature = "static-files")]
use crate::static_files::{self, StaticFiles};
use crate::timeout_range::{LONGEST_TIMEOUT, SHORTEST_TIMEOUT};
#[cfg(feature = "multipart")]
use crate::upload::Uploads;
use crate::validation::validation_failed;
#[cfg(feature = "websocket")]
use crate::websocket::{AcceptKey, BoxedWebSocketHandler, WebSocketLimits, WebSocketOrigins, open};
use check::{Checked, Inputs, check_description};
use extract::{BodyRejection, extract_arguments, read_body, read_query};
#[cfg(feature = "multipart")]
use extract::{Content, content};
#[cfg(feature = "static-files")]
use mount::Mount;
use path::{PathPattern, decode_segments};
use table::{Lookup, RouteTable};
use urls::{Names, Target};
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
    // a WebSocket route answers only handshakes, which no other route answers
    #[cfg(feature = "websocket")]
    websockets: RouteTable<WebSocketRoute>,
    // the deepest first, so a mount inside another answers for its own paths
    #[cfg(feature = "static-files")]
    mounts: Vec<Mount>,
    names: Names,
    limits: InputLimits,
    #[cfg(feature = "websocket")]
    websocket_limits: WebSocketLimits,
    #[cfg(feature = "websocket")]
    websocket_origins: WebSocketOrigins,
    // so a router whose routes all keep the server's body limit and read timeout looks nothing up for them
    has_body_settings: bool,
    #[cfg(feature = "multipart")]
    forms: Forms,
}

// where the multipart forms of a router's routes keep their files, and which routes read them
#[cfg(feature = "multipart")]
#[derive(Debug, Default)]
struct Forms {
    uploads: Uploads,
    // so a router without form routes looks nothing up for a multipart body
    read: bool,
    // so a router whose routes take no files checks no upload directory
    take_files: bool,
}

// how a route reads a multipart form, as it arrives, with or without a temporary file for its files
#[cfg(feature = "multipart")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormUse {
    None,
    Fields,
    Files,
}

#[cfg(feature = "multipart")]
impl FormUse {
    fn of(inputs: &Inputs) -> Self {
        match (&inputs.body, &inputs.encoding) {
            (Some(schema), BodyEncoding::Form) => {
                let takes_files = schema
                    .fields()
                    .is_some_and(|fields| fields.iter().any(|field| field.schema().takes_files()));
                if takes_files {
                    Self::Files
                } else {
                    Self::Fields
                }
            }
            _ => Self::None,
        }
    }
}

struct Route {
    #[cfg(feature = "openapi")]
    name: Option<String>,
    // shared with the thread that reads a large body
    inputs: Arc<Inputs>,
    body_limit: Option<usize>,
    body_read_timeout: ReadTimeout,
    input_limits: Resolved<InputLimits>,
    #[cfg(feature = "rate-limit")]
    rate_limit: Option<RateLimit>,
    #[cfg(feature = "multipart")]
    form: FormUse,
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
    pub(crate) rate_limited: bool,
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
            names: Names::default(),
            limits: InputLimits::default(),
            #[cfg(feature = "websocket")]
            websocket_limits: WebSocketLimits::default(),
            #[cfg(feature = "websocket")]
            websocket_origins: WebSocketOrigins::default(),
            has_body_settings: false,
            #[cfg(feature = "multipart")]
            forms: Forms::default(),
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
    /// Returns a [`RouteError`] when the description is invalid, its
    /// [body read timeout](RouteDescription::with_body_read_timeout) is out of range, its
    /// [name](RouteDescription::with_name) is taken, or the route matches the same requests as
    /// one already added; the router is then left as it was.
    pub fn route(
        &mut self,
        description: RouteDescription,
        handler: impl RouteHandler,
    ) -> Result<(), RouteError> {
        let pattern = parse_path(&description)?;
        let named = self.check_name(description.name(), &pattern, Protocol::Http)?;
        let method = description.method().clone();
        #[cfg(feature = "openapi")]
        let name = description.name().map(|name| name.as_str().to_owned());
        #[cfg(feature = "openapi")]
        let (tags, docs) = (description.tags().to_vec(), description.docs().clone());
        let body_limit = description.body_limit();
        let body_read_timeout = check_body_read_timeout(&description)?;
        #[cfg(feature = "websocket")]
        websocket::refuse_websocket_settings(&description)?;
        let input_limits = Resolved::new(description.input_limits(), self.limits);
        #[cfg(feature = "rate-limit")]
        let rate_limit = description.rate_limit().cloned();
        let Checked {
            inputs,
            #[cfg(feature = "openapi")]
            responses,
            #[cfg(feature = "openapi")]
            security,
            #[cfg(feature = "openapi")]
            scopes,
        } = check_description(description, &pattern)?;
        #[cfg(feature = "multipart")]
        let form = FormUse::of(&inputs);
        self.routes.insert(
            method,
            pattern,
            Route {
                #[cfg(feature = "openapi")]
                name,
                inputs: Arc::new(inputs),
                body_limit,
                body_read_timeout,
                input_limits,
                #[cfg(feature = "rate-limit")]
                rate_limit,
                #[cfg(feature = "multipart")]
                form,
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
        self.push_name(named);
        self.has_body_settings |= body_limit.is_some() || body_read_timeout != ReadTimeout::Server;
        #[cfg(feature = "multipart")]
        {
            self.forms.read |= form != FormUse::None;
            self.forms.take_files |= form == FormUse::Files;
        }
        Ok(())
    }

    /// Serves `files` under `path`, for the paths below it that no route matches.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the path is invalid or already mounted, or the
    /// [name](StaticFiles::name) is empty or taken.
    #[cfg(feature = "static-files")]
    pub fn mount(&mut self, path: impl Into<String>, files: StaticFiles) -> Result<(), RouteError> {
        let name = files
            .mount_name()
            .map(|name| RouteName::Given(name.to_owned()));
        let mount = Mount::new(path.into(), files)?;
        let named = match name {
            Some(name) => {
                let target = Target::Mount {
                    path: mount.path().to_owned(),
                    segments: mount.segments().to_vec(),
                };
                self.names.check(&name, &target)?;
                Some((name, target))
            }
            None => None,
        };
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
        self.push_name(named);
        Ok(())
    }

    // checked before the route is added, so a refused route leaves no name behind
    fn check_name(
        &self,
        name: Option<&RouteName>,
        pattern: &PathPattern,
        protocol: Protocol,
    ) -> Result<Option<(RouteName, Target)>, RouteError> {
        let Some(name) = name else {
            return Ok(None);
        };
        let target = Target::Route {
            pattern: pattern.clone(),
            protocol,
        };
        self.names.check(name, &target)?;
        Ok(Some((name.clone(), target)))
    }

    fn push_name(&mut self, named: Option<(RouteName, Target)>) {
        if let Some((name, target)) = named {
            self.names.push(name, target);
        }
    }

    /// The paths of the named routes and mounts, which build a route's URL from its name.
    #[must_use]
    pub fn urls(&self) -> RouteUrls {
        self.names.urls()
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
                #[cfg(feature = "rate-limit")]
                rate_limited: route.rate_limit.is_some(),
                #[cfg(not(feature = "rate-limit"))]
                rate_limited: false,
            })
            .collect()
    }

    async fn dispatch(&self, request: &Request) -> Dispatch<'_> {
        if let Err(error) = check_single_headers(request.headers()) {
            return Dispatch::Respond(malformed(error));
        }
        // hyper lets a raw UTF-8 byte through, which would match as its percent escape does
        if !request
            .uri()
            .path_and_query()
            .is_none_or(|target| target.as_str().is_ascii())
        {
            return Dispatch::Respond(malformed(InputError::NonAsciiTarget));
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
                #[cfg(feature = "rate-limit")]
                if let Some(refusal) = route
                    .rate_limit
                    .as_ref()
                    .and_then(|limit| limit.refusal(request))
                {
                    return Dispatch::Respond(refusal);
                }
                let limits = &route.input_limits.resolved;
                let body_limit = body_limit(route, request);
                if body_limit.is_some_and(|limit| request.body().len() > limit) {
                    return Dispatch::Respond(body_refused(BodyRefusal::TooLarge));
                }
                // a query past its limit is refused before a body is read
                let query = match read_query(&route.inputs, request, limits) {
                    Ok(query) => query,
                    Err(error) => return Dispatch::Respond(malformed(error)),
                };
                #[cfg(feature = "multipart")]
                let uploads = (route.form == FormUse::Files).then_some(&self.forms.uploads);
                let read = read_body(
                    &route.inputs,
                    request,
                    limits,
                    #[cfg(feature = "multipart")]
                    uploads,
                    #[cfg(feature = "multipart")]
                    body_limit,
                );
                let body = match read.await {
                    Some(Ok(body)) => body,
                    Some(Err(BodyRejection::Invalid(errors))) => {
                        return Dispatch::Respond(validation_failed(errors, limits.error_limit()));
                    }
                    Some(Err(BodyRejection::Malformed(error))) => {
                        return Dispatch::Respond(malformed(error));
                    }
                    #[cfg(feature = "multipart")]
                    Some(Err(BodyRejection::Refused(refusal))) => {
                        return Dispatch::Respond(body_refused(refusal));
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

    /// How the server reads the body of the request with this head: within the limit and read timeout of the route it matches, when that route has its own ([limit](RouteDescription::with_body_limit), [timeout](RouteDescription::with_body_read_timeout)), and with the `multipart` feature, a multipart form as it arrives.
    ///
    /// A server asks before it reads the body, so a request matching no such route gets the
    /// default, which reads the whole body within the server's limit and timeout, as does a
    /// WebSocket handshake. A form read as it arrives reaches the middleware with an empty body,
    /// unless one [reads it whole](crate::read_whole_body).
    #[must_use]
    pub fn body_reading(&self, head: &http::request::Parts) -> BodyReading {
        #[cfg(feature = "multipart")]
        let multipart =
            self.forms.read && matches!(content(&head.headers), Content::Multipart { .. });
        #[cfg(not(feature = "multipart"))]
        let multipart = false;
        if !(self.has_body_settings || multipart) || is_handshake_head(&head.method, &head.headers)
        {
            return BodyReading::default();
        }
        let Ok(segments) = decode_segments(head.uri.path()) else {
            return BodyReading::default();
        };
        let Lookup::Found { value: route, .. } = self.routes.lookup(&head.method, &segments) else {
            return BodyReading::default();
        };
        let reading = BodyReading::default().with_read_timeout_setting(route.body_read_timeout);
        let reading = match route.body_limit {
            Some(limit) => reading.with_limit(limit),
            None => reading,
        };
        #[cfg(feature = "multipart")]
        if multipart && route.form != FormUse::None {
            return reading.streamed();
        }
        reading
    }

    /// Sets the directory the files of a multipart form are written to once the form is past its [memory limit](InputLimits::with_file_memory_limit), the system's temporary directory by default.
    ///
    /// Each request writes its files to one temporary file there, which no other process can
    /// open and which is deleted once the last of its files is dropped. When a route takes
    /// files, [startup](RequestHandler::startup) creates one to check the directory, and fails
    /// if it can't.
    #[cfg(feature = "multipart")]
    pub fn set_upload_directory(&mut self, directory: impl Into<PathBuf>) {
        self.forms.uploads.set_directory(directory.into());
    }

    /// Sets how many bytes of uploads all requests together may keep on disk at once, 1 GiB by default; an upload past it answers 503.
    ///
    /// The files of one request share one temporary file, which counts whole until the last of
    /// them is dropped, even after the request is answered: a handler that keeps one file keeps
    /// the room every file of its request took. `None` turns the limit off.
    #[cfg(feature = "multipart")]
    pub fn set_upload_disk_limit(&mut self, bytes: impl Into<Option<u64>>) {
        self.forms.uploads.set_disk_limit(bytes.into());
    }

    // a form the server left unread for the route its path named, when a middleware sent it to a route that doesn't read it as it arrives, which then gets the whole body
    #[cfg(feature = "multipart")]
    async fn read_unread_body(&self, mut request: Request) -> Result<Request, BodyRefusal> {
        let Some(chunks) = UnreadBody::take_from(&request) else {
            return Ok(request);
        };
        let route = decode_segments(request.uri().path())
            .ok()
            .and_then(
                |segments| match self.routes.lookup(request.method(), &segments) {
                    Lookup::Found { value, .. } => Some(value),
                    _ => None,
                },
            );
        let Some(route) = route else {
            return Ok(request);
        };
        let streamed = route.form != FormUse::None
            && matches!(content(request.headers()), Content::Multipart { .. });
        if streamed {
            UnreadBody::add_to(chunks, request.extensions_mut());
            return Ok(request);
        }
        let limit = body_limit(route, &request).unwrap_or(usize::MAX);
        *request.body_mut() = chunks.limited(limit, None).0.into_bytes().await?;
        Ok(request)
    }

    /// Answers `request` with the route it matches.
    // the signature promises Send, which an async fn would leave to inference
    pub fn handle(&self, request: Request) -> impl Future<Output = Response> + Send + '_ {
        self.respond(request)
    }

    async fn respond(&self, request: Request) -> Response {
        #[cfg(feature = "multipart")]
        let request = match self.read_unread_body(request).await {
            Ok(request) => request,
            Err(refusal) => return body_refused(refusal),
        };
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

    fn body_reading(&self, head: &http::request::Parts) -> BodyReading {
        Router::body_reading(self, head)
    }

    // only a directory that can hold the files of a form past its memory limit lets the app start
    #[cfg(feature = "multipart")]
    async fn startup(&self) -> Result<(), Box<dyn Error + Send + Sync>> {
        if self.forms.take_files {
            self.forms.uploads.check().await?;
        }
        Ok(())
    }
}

fn not_found() -> Response {
    HttpError::new(StatusCode::NOT_FOUND, "Not Found").into_response()
}

// the server read the body within the limit of the route the path named as it arrived, which a middleware may have changed since, so the route found holds it to its own, or the server's
fn body_limit(route: &Route, request: &Request) -> Option<usize> {
    route.body_limit.or_else(|| {
        request
            .extensions()
            .get::<ServerBodyLimit>()
            .map(|ServerBodyLimit(limit)| *limit)
    })
}

fn check_body_read_timeout(description: &RouteDescription) -> Result<ReadTimeout, RouteError> {
    let timeout = description.body_read_timeout();
    match timeout {
        ReadTimeout::Set(Some(given)) if !(SHORTEST_TIMEOUT..=LONGEST_TIMEOUT).contains(&given) => {
            Err(RouteError::BodyReadTimeoutOutOfRange {
                method: description.method().clone(),
                path: description.path().to_owned(),
                timeout: given,
                shortest: SHORTEST_TIMEOUT,
                longest: LONGEST_TIMEOUT,
            })
        }
        _ => Ok(timeout),
    }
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
            "InputLimits { query_parameters: None, form_fields: None, files: None, field_size: None, file_size: None, file_memory: Unset, part_header_size: None, errors: None, error_input_size: None, error_location_size: None }"
        } else {
            "InputLimits { query_parameters: None, form_fields: None, field_size: None, errors: None, error_input_size: None, error_location_size: None }"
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
        let forms = if cfg!(feature = "multipart") {
            ", forms: Forms { uploads: Uploads { directory: None, disk: DiskUsage { limit: Some(1073741824), used: 0 }, .. }, read: false, take_files: false }"
        } else {
            ""
        };
        format!(
            "Router {{ routes: [{listed}], {websockets}{mounts}names: [], limits: {limits}, \
             {websocket_settings}has_body_settings: false{forms} }}"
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
