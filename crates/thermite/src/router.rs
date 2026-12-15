#[cfg(feature = "static-files")]
mod mount;

use std::time::Duration;

use http::Method;
#[cfg(feature = "rate-limit")]
use thermite_core::RateLimit;
#[cfg(feature = "static-files")]
use thermite_core::StaticFiles;
use thermite_core::{InputLimits, RouteError};
#[cfg(feature = "websocket")]
use thermite_core::{IntoWebSocketOrigins, InvalidOrigin, WebSocketLimits, WebSocketOrigins};

use crate::dependency::{Dependency, RouteDependency};
use crate::handler::Handler;
use crate::method_routes::method_routes;
use crate::route::{BodyReadTimeout, Nesting, Route, RouteLimits};
#[cfg(feature = "websocket")]
use crate::websocket::WebSocketHandler;
#[cfg(feature = "static-files")]
use mount::Mount;

/// A group of routes with a shared prefix, tags and dependencies.
///
/// A route can read path parameters from the prefixes around it, so routes are checked only
/// once the router is included in the app, by [`App::include_router`](crate::App::include_router).
///
/// ```
/// use thermite::{App, RouteError, Router, get, routes};
///
/// #[get("/me")]
/// async fn read_me() -> &'static str {
///     "the current user"
/// }
///
/// fn users() -> Router {
///     Router::new()
///         .prefix("/users")
///         .tag("users")
///         .routes(routes![read_me])
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().include_router(users())
/// }
/// # assert!(app().is_ok());
/// ```
#[derive(Debug, Default)]
pub struct Router {
    prefix: String,
    tags: Vec<String>,
    dependencies: Vec<RouteDependency>,
    scopes: Vec<String>,
    limits: RouteLimits,
    // an error building them is reported when the router is included
    #[cfg(feature = "websocket")]
    websocket_origins: Option<Result<WebSocketOrigins, InvalidOrigin>>,
    routes: Vec<Route>,
    #[cfg(feature = "static-files")]
    mounts: Vec<Mount>,
    // from a router included in this one, reported when this one is included in the app
    invalid: Option<RouteError>,
}

impl Router {
    /// A router with no routes, prefix, tags or dependencies.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts `prefix` in front of every route's path, such as `/users`.
    ///
    /// It starts with `/` and does not end with one; any other prefix makes
    /// including the router fail. It may hold path parameters, which its routes can read.
    #[must_use]
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// Adds a tag to every route, which groups them in the docs.
    #[must_use]
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// The largest request body in bytes for every HTTP route of the router without [its own](Route::body_limit).
    ///
    /// It reaches the routers included in this one too, the innermost router's limit winning.
    /// WebSocket routes, which read no body, are left as they are. The body is read whole before
    /// any dependency or middleware runs, and must arrive within the
    /// [body read timeout](Self::body_read_timeout), so a large limit may need that raised too.
    ///
    /// ```
    /// use thermite::{App, RouteError, Router, post, routes};
    ///
    /// #[post("/")]
    /// async fn upload_video() {}
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     let videos = Router::new()
    ///         .prefix("/videos")
    ///         .body_limit(500 * 1024 * 1024)
    ///         .routes(routes![upload_video]);
    ///     App::new().include_router(videos)
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn body_limit(mut self, bytes: usize) -> Self {
        self.limits.body = Some(bytes);
        self
    }

    /// How long a client may take to send a body to every HTTP route of the router without [its own](Route::body_read_timeout) timeout, in place of the server's.
    ///
    /// It reaches the routers included in this one too, the innermost router's timeout winning,
    /// and `None` turns the timeout off for those routes. WebSocket routes, which read no body,
    /// are left as they are. Including the router fails with
    /// [`RouteError::BodyReadTimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, RouteError, Router, post, routes};
    ///
    /// #[post("/")]
    /// async fn upload_video() {}
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     let videos = Router::new()
    ///         .prefix("/videos")
    ///         .body_limit(500 * 1024 * 1024)
    ///         .body_read_timeout(Duration::from_secs(600))
    ///         .routes(routes![upload_video]);
    ///     App::new().include_router(videos)
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn body_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.limits.body_read_timeout = Some(BodyReadTimeout(timeout.into()));
        self
    }

    /// How much of a query string or form body every route of the router reads, and how much their 422 reports, for those without [their own](Route::input_limits).
    ///
    /// Only the limits set in `limits` change, each one on its own: a route's own limit comes
    /// first, then the innermost router's that sets it, then the app's
    /// [`InputLimits`](crate::App::input_limits). It reaches the routers included in this one
    /// too, and a WebSocket route reads its handshake's query under them as well. A later call
    /// replaces an earlier one.
    #[must_use]
    pub fn input_limits(mut self, limits: InputLimits) -> Self {
        self.limits.input = limits;
        self
    }

    /// Counts the requests of every route of the router without [its own](Route::rate_limit) limit against `limit`, together.
    ///
    /// The routes share one count, so a client may send `limit`'s requests to them all
    /// together, not to each. It reaches the routers included in this one too, the innermost
    /// router's limit winning, and WebSocket routes count their handshakes. A limit added as
    /// middleware with [`App::middleware`](crate::App::middleware) counts each request as well,
    /// first. A later call replaces an earlier one.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, RateLimit, Router, post, routes};
    ///
    /// #[post("/reports")]
    /// async fn create_report() {}
    ///
    /// fn app() -> Result<App, Box<dyn std::error::Error>> {
    ///     let reports = Router::new()
    ///         .prefix("/admin")
    ///         .rate_limit(RateLimit::builder(10, Duration::from_secs(60)).build()?)
    ///         .routes(routes![create_report]);
    ///     Ok(App::new().include_router(reports)?)
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[cfg(feature = "rate-limit")]
    #[must_use]
    pub fn rate_limit(mut self, limit: RateLimit) -> Self {
        self.limits.rate_limit = Some(limit);
        self
    }

    /// The message size, pings and idle timeout of every WebSocket route of the router, for those without [their own](Route::websocket_limits).
    ///
    /// Only the limits set in `limits` change, each one on its own: a route's own limit comes
    /// first, then the innermost router's that sets it, then the app's
    /// [`WebSocketLimits`](crate::App::websocket_limits). It reaches the routers included in
    /// this one too; HTTP routes are left as they are. A later call replaces an earlier one, and
    /// a timeout out of range makes including the router in the app fail with
    /// [`RouteError::WebSocketTimeoutOutOfRange`], whether or not a route takes it.
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn websocket_limits(mut self, limits: WebSocketLimits) -> Self {
        self.limits.websocket = Some(limits);
        self
    }

    /// The pages a browser may open every WebSocket route of the router from, for those without [their own](Route::websocket_origins).
    ///
    /// They are taken whole: a route's own come first, then the innermost router's, then the
    /// app's [`WebSocketOrigins`](crate::App::websocket_origins). They reach the routers included
    /// in this one too; HTTP routes are left as they are. A later call replaces earlier origins.
    ///
    /// It also takes the `Result` of building them, as `WebSocketOrigins::listed([...])` returns
    /// it: an origin that is not one makes including the router in the app fail with
    /// [`RouteError::InvalidWebSocketOrigin`], whether or not a route takes them, and a later
    /// call doesn't replace the error.
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn websocket_origins(mut self, origins: impl IntoWebSocketOrigins) -> Self {
        crate::route::replace_origins(&mut self.websocket_origins, origins);
        self
    }

    /// Runs the dependency `T` for every route of the router, its value unused.
    ///
    /// It counts for every route, whether added before or after it, and for the routes of the
    /// routers included in this one. It runs before their own dependencies and is documented
    /// on each, as [`Handler::dependency`](crate::Handler::dependency) describes; the routers
    /// around this one and the app run theirs before it. Static files mounted on the router
    /// don't run it.
    ///
    /// ```
    /// use thermite::{App, Dependency, Header, HttpError, Model, RouteError, Router, get, routes};
    /// # use serde::Deserialize;
    ///
    /// #[derive(Deserialize, Model)]
    /// #[model(unknown_fields = "ignore")]
    /// struct TokenHeader {
    ///     x_token: String,
    /// }
    ///
    /// #[derive(Clone)]
    /// struct VerifiedToken;
    ///
    /// impl Dependency for VerifiedToken {
    ///     type Needs = Header<TokenHeader>;
    ///     type Rejection = HttpError;
    ///
    ///     async fn resolve(Header(header): Header<TokenHeader>) -> Result<Self, HttpError> {
    ///         # let _ = header.x_token;
    ///         Ok(Self)
    ///     }
    /// }
    ///
    /// #[get("")]
    /// async fn read_items() -> &'static str {
    ///     "the items"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().include_router(
    ///         Router::new()
    ///             .prefix("/items")
    ///             .dependency::<VerifiedToken>()
    ///             .routes(routes![read_items]),
    ///     )
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn dependency<T: Dependency>(mut self) -> Self {
        self.dependencies.push(RouteDependency::of::<T>());
        self
    }

    /// Requires OAuth2 scopes on every route of the router, ahead of the route's own.
    ///
    /// Like [`dependency`](Router::dependency), it counts for every route of the router and of
    /// the routers included in it, and the scopes of the routers around this one come first.
    /// [`SecurityScopes`](crate::SecurityScopes) has what the route requires.
    #[must_use]
    pub fn scopes<Scope: Into<String>>(mut self, scopes: impl IntoIterator<Item = Scope>) -> Self {
        self.scopes.extend(scopes.into_iter().map(Into::into));
        self
    }

    /// Adds `handler` as the route for `method` at `path`.
    #[must_use]
    pub fn route<Function, Extractors>(
        mut self,
        method: Method,
        path: impl Into<String>,
        handler: Function,
    ) -> Self
    where
        Function: Handler<Extractors>,
        Extractors: 'static,
    {
        self.routes.push(Route::new(method, path, handler));
        self
    }

    method_routes!(
        #[must_use]
        Self
    );

    /// Adds `handler` as the WebSocket route at `path`.
    #[cfg(feature = "websocket")]
    #[must_use]
    pub fn websocket<Function, Extractors>(
        mut self,
        path: impl Into<String>,
        handler: Function,
    ) -> Self
    where
        Function: WebSocketHandler<Extractors>,
        Extractors: 'static,
    {
        self.routes.push(Route::websocket(path, handler));
        self
    }

    /// Adds the routes of handlers written with the route attributes, usually through [`routes!`](crate::routes).
    #[must_use]
    pub fn routes(mut self, routes: impl IntoIterator<Item = Route>) -> Self {
        self.routes.extend(routes);
        self
    }

    /// Serves `files` under `path`, nested under the router's prefix.
    #[cfg(feature = "static-files")]
    #[must_use]
    pub fn mount(mut self, path: impl Into<String>, files: StaticFiles) -> Self {
        self.mounts.push(Mount {
            path: path.into(),
            files,
            invalid: None,
        });
        self
    }

    /// Nests `router` inside this one, its routes under both prefixes, with both sets of tags and dependencies.
    #[must_use]
    pub fn include_router(mut self, router: Router) -> Self {
        let parts = router.into_parts();
        #[cfg(feature = "static-files")]
        self.mounts.extend(parts.mounts);
        self.invalid = self.invalid.or(parts.invalid);
        self.routes(parts.routes)
    }

    pub(crate) fn into_parts(self) -> RouterParts<impl Iterator<Item = Route>> {
        let Self {
            prefix,
            tags,
            dependencies,
            scopes,
            limits,
            #[cfg(feature = "websocket")]
            websocket_origins,
            routes,
            #[cfg(feature = "static-files")]
            mounts,
            invalid,
        } = self;
        #[cfg(feature = "websocket")]
        let invalid = invalid
            .or_else(|| {
                limits
                    .websocket
                    .and_then(|websocket| websocket.check().err())
            })
            .or_else(|| match &websocket_origins {
                Some(Err(error)) => Some(RouteError::InvalidWebSocketOrigin {
                    path: None,
                    error: error.clone(),
                }),
                _ => None,
            });
        #[cfg(feature = "websocket")]
        let websocket_origins = websocket_origins.and_then(Result::ok);
        #[cfg(feature = "static-files")]
        let mounts = mounts
            .into_iter()
            .map(|mount| mount.nest_in(&prefix))
            .collect();
        let routes = routes.into_iter().map(move |route| {
            route.nest_in(&Nesting {
                prefix: &prefix,
                tags: &tags,
                dependencies: &dependencies,
                scopes: &scopes,
                limits: limits.clone(),
                #[cfg(feature = "websocket")]
                websocket_origins: websocket_origins.as_ref(),
            })
        });
        RouterParts {
            routes,
            #[cfg(feature = "static-files")]
            mounts,
            invalid,
        }
    }
}

// what a router gives the app or the router including it, its paths under its prefix
pub(crate) struct RouterParts<Routes> {
    pub(crate) routes: Routes,
    #[cfg(feature = "static-files")]
    pub(crate) mounts: Vec<Mount>,
    // from a router included in it, or its own WebSocket limits
    pub(crate) invalid: Option<RouteError>,
}
