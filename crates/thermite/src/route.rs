use std::fmt;
use std::time::Duration;

use http::Method;
#[cfg(feature = "rate-limit")]
use thermite_core::RateLimit;
use thermite_core::{InputLimits, RouteDescription, RouteError};
#[cfg(feature = "websocket")]
use thermite_core::{IntoWebSocketOrigins, InvalidOrigin, WebSocketLimits, WebSocketOrigins};

use crate::dependency::{RouteDependencies, RouteDependency};
use crate::handler::{Handler, HandlerEndpoint, RequestSetup};
use crate::lifespan::Lifespan;
use crate::requirements::Requirements;
#[cfg(feature = "websocket")]
use crate::websocket::{WebSocketEndpoint, WebSocketHandler};

// the scope and dependencies are known only once the routers around the route have added theirs
type AddRoute = Box<
    dyn FnOnce(
            &mut thermite_core::Router,
            RouteDescription,
            RequestSetup,
            RouteDependencies,
        ) -> Result<(), RouteError>
        + Send
        + Sync,
>;

/// A handler with its method and path, ready to add to an [`App`](crate::App) or a [`Router`](crate::Router).
///
/// The route attributes, such as [`get`](crate::get), make one for each function, which
/// [`routes!`](crate::routes) collects.
pub struct Route {
    kind: Kind,
    description: RouteDescription,
    // outermost router's first
    tags: Vec<String>,
    limits: RouteLimits,
    // the route's own, or else the innermost router's that sets them, taken whole
    #[cfg(feature = "websocket")]
    // an error building them is kept for adding the route to report
    websocket_origins: Option<Result<WebSocketOrigins, InvalidOrigin>>,
    requirements: Requirements,
    add: AddRoute,
}

// the route's own, or else those of the innermost router around it that sets them
#[derive(Debug, Clone, Default)]
pub(crate) struct RouteLimits {
    pub(crate) body: Option<usize>,
    pub(crate) body_read_timeout: Option<BodyReadTimeout>,
    // each input limit merged on its own, as `InputLimits::or` does
    pub(crate) input: InputLimits,
    #[cfg(feature = "rate-limit")]
    pub(crate) rate_limit: Option<RateLimit>,
    // set on an HTTP route only by its own call, which the core refuses
    #[cfg(feature = "websocket")]
    pub(crate) websocket: Option<WebSocketLimits>,
}

impl RouteLimits {
    fn or(self, outer: &Self) -> Self {
        Self {
            body: self.body.or(outer.body),
            body_read_timeout: self.body_read_timeout.or(outer.body_read_timeout),
            input: self.input.or(outer.input),
            #[cfg(feature = "rate-limit")]
            rate_limit: self.rate_limit.or_else(|| outer.rate_limit.clone()),
            #[cfg(feature = "websocket")]
            websocket: match (self.websocket, outer.websocket) {
                (Some(own), Some(outer)) => Some(own.or(outer)),
                (own, outer) => own.or(outer),
            },
        }
    }

    fn add_to(self, mut description: RouteDescription) -> RouteDescription {
        if let Some(bytes) = self.body {
            description = description.with_body_limit(bytes);
        }
        if let Some(BodyReadTimeout(timeout)) = self.body_read_timeout {
            description = description.with_body_read_timeout(timeout);
        }
        #[cfg(feature = "websocket")]
        if let Some(limits) = self.websocket {
            description = description.with_websocket_limits(limits);
        }
        #[cfg(feature = "rate-limit")]
        if let Some(limit) = self.rate_limit {
            description = description.with_rate_limit(limit);
        }
        description.with_input_limits(self.input)
    }
}

// a body read timeout a route or router set, `None` turning it off
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BodyReadTimeout(pub(crate) Option<Duration>);

// what a router passes on to each of its routes
pub(crate) struct Nesting<'router> {
    pub(crate) prefix: &'router str,
    pub(crate) tags: &'router [String],
    pub(crate) dependencies: &'router [RouteDependency],
    pub(crate) scopes: &'router [String],
    pub(crate) limits: RouteLimits,
    #[cfg(feature = "websocket")]
    pub(crate) websocket_origins: Option<&'router WebSocketOrigins>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Http,
    #[cfg(feature = "websocket")]
    WebSocket,
}

impl Route {
    /// A route answering `method` at `path` with `handler`.
    pub fn new<Function, Extractors>(
        method: Method,
        path: impl Into<String>,
        handler: Function,
    ) -> Self
    where
        Function: Handler<Extractors>,
        Extractors: 'static,
    {
        let mut requirements = Requirements::default();
        <Function as Handler<Extractors>>::require(&mut requirements);
        Self {
            kind: Kind::Http,
            description: handler.describe(RouteDescription::new(method, path)),
            tags: Vec::new(),
            limits: RouteLimits::default(),
            #[cfg(feature = "websocket")]
            websocket_origins: None,
            requirements,
            add: Box::new(move |router, description, setup, dependencies| {
                router.route(
                    description,
                    HandlerEndpoint::<_, Extractors>::new(handler, setup, dependencies),
                )
            }),
        }
    }

    /// A WebSocket route at `path`; the handshake is a GET, which only WebSocket routes answer.
    ///
    /// A session ends with no response for background tasks to run after, so adding a route
    /// whose handler or one of its dependencies, the routers' and the app's included, takes
    /// [`BackgroundTasks`](crate::BackgroundTasks) fails with
    /// [`RouteError::WebSocketBackgroundTasks`].
    #[cfg(feature = "websocket")]
    pub fn websocket<Function, Extractors>(path: impl Into<String>, handler: Function) -> Self
    where
        Function: WebSocketHandler<Extractors>,
        Extractors: 'static,
    {
        let mut requirements = Requirements::default();
        <Function as WebSocketHandler<Extractors>>::require(&mut requirements);
        Self {
            kind: Kind::WebSocket,
            description: handler.describe(RouteDescription::new(Method::GET, path)),
            tags: Vec::new(),
            limits: RouteLimits::default(),
            websocket_origins: None,
            requirements,
            add: Box::new(move |router, description, setup, dependencies| {
                router.websocket(
                    description,
                    WebSocketEndpoint::<_, Extractors>::new(handler, setup, dependencies),
                )
            }),
        }
    }

    /// Names the route, in place of its handler's name, so [`RequestInfo::url_for`](crate::RequestInfo::url_for) can build its URL; a closure has no name of its own.
    ///
    /// The name also gives the operation its summary and id in the docs. A route attribute takes
    /// it as `name = "read_item"`. Adding the route fails with
    /// [`RouteError::DuplicateRouteName`] when a route or mount at another path, with the same
    /// parameters, already goes by it, and with [`RouteError::EmptyRouteName`] when it is
    /// empty. Routes at the same path, such as a GET and a POST, may share a name, since they
    /// have the same URL.
    ///
    /// ```
    /// use thermite::{App, Method, Route, RouteError};
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes([Route::new(Method::GET, "/", || async { "home" }).name("home")])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.description = self.description.with_name(name);
        self
    }

    /// Adds a tag, listed after those of the routers around the route.
    ///
    /// This and the other docs settings below are what the route attributes take, such as
    /// `#[get("/items", tags("items"), summary = "Read the items")]`. A WebSocket route is not in
    /// the docs, so they change nothing for one.
    #[must_use]
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Gives the operation a summary in the docs, in place of the one made from the handler's name.
    #[must_use]
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.description = self.description.with_summary(summary);
        self
    }

    /// Gives the operation a description in the docs, in Markdown; the route attributes give the handler's doc comment.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = self.description.with_description(description);
        self
    }

    /// Describes the route's success in the docs in place of `Successful Response`.
    #[must_use]
    pub fn response_description(mut self, description: impl Into<String>) -> Self {
        self.description = self.description.with_response_description(description);
        self
    }

    /// Gives the operation this id in the docs, in place of the one made from the handler's name, path and method.
    #[must_use]
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.description = self.description.with_operation_id(operation_id);
        self
    }

    /// Marks the operation deprecated in the docs while still serving it; the route attributes do this for a handler marked `#[deprecated]`.
    #[must_use]
    pub fn deprecated(mut self) -> Self {
        self.description = self.description.deprecated();
        self
    }

    /// Leaves the route out of the docs while still serving it.
    #[must_use]
    pub fn excluded_from_schema(mut self) -> Self {
        self.description = self.description.excluded_from_schema();
        self
    }

    /// The largest request body in bytes this route takes, in place of the server's limit, 2 MiB by default.
    ///
    /// The server learns the route before it reads the body, so the limit can be larger or
    /// smaller than [`Server::with_body_limit`](crate::Server::with_body_limit); a longer body is
    /// answered with 413. The body must still arrive within the
    /// [body read timeout](Self::body_read_timeout), the server's unless the route has its own.
    /// A route attribute takes it as `body_limit = 10 * 1024 * 1024`. It
    /// comes before the limit of a [`Router`](crate::Router) around the route, and a WebSocket
    /// route, which reads no body, fails to be added with one.
    ///
    /// ```
    /// use thermite::{App, Method, Route, RouteError};
    ///
    /// async fn upload() {}
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes([Route::new(Method::POST, "/upload", upload).body_limit(50 * 1024 * 1024)])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.limits.body = Some(bytes);
        self
    }

    /// How long a client may take to send this route's body once the request's head is in, in place of the server's [body read timeout](crate::Server::with_body_read_timeout), 30 seconds by default.
    ///
    /// A route taking large files can wait longer for them, without the server waiting as long
    /// for every other body; a slower body is answered with 408. `None` turns the timeout off
    /// for the route. The server learns the route before it reads the body, by the path as the
    /// request arrives, so a middleware changing the path doesn't change the timeout. A route
    /// attribute takes it as `body_read_timeout = Duration::from_secs(600)`. It comes before
    /// the timeout of a [`Router`](crate::Router) around the route. Adding the route fails with
    /// [`RouteError::BodyReadTimeoutOutOfRange`] for a timeout of zero or longer than 365 days,
    /// and a WebSocket route, which reads no body, fails to be added with one.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, Method, Route, RouteError};
    ///
    /// async fn upload() {}
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes([Route::new(Method::POST, "/upload", upload)
    ///         .body_limit(500 * 1024 * 1024)
    ///         .body_read_timeout(Duration::from_secs(600))])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn body_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.limits.body_read_timeout = Some(BodyReadTimeout(timeout.into()));
        self
    }

    /// How much of a query string or form body this route reads, and how much its 422 reports, in place of its router's or the app's [`InputLimits`](crate::App::input_limits).
    ///
    /// Only the limits set in `limits` change: one left unset is taken from the innermost
    /// [`Router`](crate::Router) around the route that sets it, or else from the app. A route
    /// attribute takes it as `input_limits = InputLimits::default()...`. A later call replaces an
    /// earlier one.
    ///
    /// ```
    /// use thermite::{App, InputLimits, Method, Route, RouteError};
    ///
    /// async fn notes() {}
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     let long_fields = InputLimits::default().with_field_size_limit(4 * 1024 * 1024);
    ///     App::new()
    ///         // the notes route keeps this, since it sets only the field size
    ///         .input_limits(InputLimits::default().with_query_parameter_limit(10))
    ///         .routes([Route::new(Method::POST, "/notes", notes).input_limits(long_fields)])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn input_limits(mut self, limits: InputLimits) -> Self {
        self.limits.input = limits;
        self
    }

    /// Counts this route's requests against `limit`, in place of the limit of a [`Router`](crate::Router) around it, answering 429 with `Retry-After` past it.
    ///
    /// The route checks it once a request has matched it, before reading its parameters, so
    /// the server has already read the body within the route's
    /// [body limit](Self::body_limit) and [read timeout](Self::body_read_timeout). A limit
    /// added as middleware with [`App::middleware`](crate::App::middleware) counts the request
    /// first, so the route's limit can only make it stricter. A limit given to several routes
    /// counts their requests together; each built on its own counts on its own. A WebSocket
    /// route counts its handshakes. With the `openapi` feature the route's operation lists the
    /// 429. A later call replaces an earlier one.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, Method, RateLimit, Route};
    ///
    /// async fn login() {}
    ///
    /// fn app() -> Result<App, Box<dyn std::error::Error>> {
    ///     let attempts = RateLimit::builder(5, Duration::from_secs(60)).build()?;
    ///     Ok(App::new().routes([Route::new(Method::POST, "/login", login).rate_limit(attempts)])?)
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[cfg(feature = "rate-limit")]
    #[must_use]
    pub fn rate_limit(mut self, limit: RateLimit) -> Self {
        self.limits.rate_limit = Some(limit);
        self
    }

    /// The message size, pings and idle timeout of this WebSocket route, in place of its router's or the app's [`WebSocketLimits`](crate::App::websocket_limits).
    ///
    /// Only the limits set in `limits` are the route's own; each one left unset is taken from
    /// the innermost router that sets it, then the app. The WebSocket attribute takes it as
    /// `websocket_limits = WebSocketLimits::default()...`. A later call replaces an earlier one.
    /// Only a WebSocket route has them: adding an HTTP route with them fails with
    /// [`RouteError::WebSocketLimitsOnHttpRoute`].
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, Route, RouteError, WebSocket, WebSocketLimits};
    ///
    /// async fn feed(socket: WebSocket) {
    ///     # let _ = socket;
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     // the server only sends here, so a quiet client is expected
    ///     let quiet = WebSocketLimits::default().with_idle_timeout(None);
    ///     App::new().routes([Route::websocket("/feed", feed).websocket_limits(quiet)])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn websocket_limits(mut self, limits: WebSocketLimits) -> Self {
        self.limits.websocket = Some(limits);
        self
    }

    /// The pages a browser may open this WebSocket route from, in place of its router's or the app's [`WebSocketOrigins`](crate::App::websocket_origins).
    ///
    /// They are taken whole: the route's replace those of the routers around it and the app's.
    /// The WebSocket attribute takes it as `websocket_origins = ...`. A later call replaces
    /// earlier origins. Only a WebSocket route has them: adding an HTTP route with them fails
    /// with [`RouteError::WebSocketOriginsOnHttpRoute`].
    ///
    /// It also takes the `Result` of building them, as an attribute, which holds no `?`, passes
    /// it on: an origin that is not one makes adding the route fail with
    /// [`RouteError::InvalidWebSocketOrigin`], and a later call doesn't replace the error.
    ///
    /// ```
    /// use thermite::{App, Route, WebSocket, WebSocketOrigins};
    ///
    /// async fn chat(socket: WebSocket) {
    ///     # let _ = socket;
    /// }
    ///
    /// fn app() -> Result<App, Box<dyn std::error::Error>> {
    ///     // the chat is embedded in the partner's site too
    ///     let origins = WebSocketOrigins::same_origin().with("https://partner.example.com")?;
    ///     Ok(App::new().routes([Route::websocket("/chat", chat).websocket_origins(origins)])?)
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn websocket_origins(mut self, origins: impl IntoWebSocketOrigins) -> Self {
        replace_origins(&mut self.websocket_origins, origins);
        self
    }

    pub(crate) fn nest_in(mut self, router: &Nesting<'_>) -> Self {
        self.description = self
            .description
            .with_prefix(router.prefix)
            .with_scopes_first(router.scopes.iter().cloned());
        self.tags.splice(0..0, router.tags.iter().cloned());
        self.requirements
            .add_route_dependencies_first(router.dependencies);
        // a router's body limit is for the routes that read a body, which a handshake has not
        let limits = match self.kind {
            #[cfg(feature = "websocket")]
            Kind::WebSocket => {
                if self.websocket_origins.is_none() {
                    self.websocket_origins = router.websocket_origins.cloned().map(Ok);
                }
                RouteLimits {
                    body: None,
                    body_read_timeout: None,
                    ..router.limits.clone()
                }
            }
            #[cfg(feature = "websocket")]
            Kind::Http => RouteLimits {
                websocket: None,
                ..router.limits.clone()
            },
            #[cfg(not(feature = "websocket"))]
            Kind::Http => router.limits.clone(),
        };
        self.limits = self.limits.or(&limits);
        self
    }

    pub(crate) fn add_to(
        mut self,
        router: &mut thermite_core::Router,
        lifespan: &mut Lifespan,
        app_dependencies: &[RouteDependency],
    ) -> Result<(), RouteError> {
        self.requirements
            .add_route_dependencies_first(app_dependencies);
        let dependencies = self.requirements.take_route_dependencies();
        let description = RouteDependency::describe_all(&dependencies, self.description);
        let description = self
            .tags
            .into_iter()
            .fold(description, RouteDescription::with_tag);
        let description = self.limits.add_to(description);
        #[cfg(feature = "websocket")]
        let description = match self.websocket_origins {
            Some(origins) => description.with_websocket_origins(origins),
            None => description,
        };
        let needed_by = shown(self.kind, &description);
        let scope = self.requirements.request_scope();
        // a session ends with no response to run tasks after, so `add` would answer Ok for nothing
        #[cfg(feature = "websocket")]
        if self.kind == Kind::WebSocket && scope.background_tasks {
            return Err(RouteError::WebSocketBackgroundTasks {
                path: description.path().to_owned(),
            });
        }
        if !scope.security_scopes && !description.scopes().is_empty() {
            lifespan.note_unchecked_scopes(&needed_by, description.scopes());
        }
        let setup = RequestSetup::new(scope, description.scopes(), lifespan.route_urls());
        (self.add)(
            router,
            description,
            setup,
            RouteDependencies::new(dependencies),
        )?;
        lifespan.require(needed_by, self.requirements);
        Ok(())
    }
}

impl fmt::Debug for Route {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&shown(self.kind, &self.description))
    }
}

fn shown(kind: Kind, description: &RouteDescription) -> String {
    match kind {
        Kind::Http => format!("{} {}", description.method(), description.path()),
        #[cfg(feature = "websocket")]
        Kind::WebSocket => format!("WEBSOCKET {}", description.path()),
    }
}

/// The routes of handlers written with the route attributes, as a list for [`App::routes`](crate::App::routes) or [`Router::routes`](crate::Router::routes).
///
/// A handler in another module is named by its path, such as `routes![items::read_item]`.
///
/// ```
/// use thermite::{App, RouteError, get, post, routes};
///
/// #[get("/items")]
/// async fn read_items() -> &'static str {
///     "all the items"
/// }
///
/// #[post("/items")]
/// async fn create_item() -> &'static str {
///     "created"
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().routes(routes![read_items, create_item])
/// }
/// # assert!(app().is_ok());
/// ```
// `#[get]` and the other attributes add a type named after the function, holding its route
#[macro_export]
macro_rules! routes {
    ($($($segment:ident)::+),* $(,)?) => {
        [$($($segment)::+::route()),*]
    };
}

// origins that could not be built stay, so a later call can't hide the mistake
#[cfg(feature = "websocket")]
pub(crate) fn replace_origins(
    current: &mut Option<Result<WebSocketOrigins, InvalidOrigin>>,
    origins: impl IntoWebSocketOrigins,
) {
    if !matches!(current, Some(Err(_))) {
        *current = Some(origins.into_websocket_origins());
    }
}
