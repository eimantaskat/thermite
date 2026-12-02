use std::any::TypeId;
use std::error::Error as StdError;
use std::future::Future;
use std::sync::Arc;

use http::Method;
#[cfg(feature = "static-files")]
use thermite_core::StaticFiles;
use thermite_core::{
    ApiServer, Contact, Docs, InputLimits, License, Middleware, MiddlewareStack, Next, OpenApi,
    Pipeline, Request, RequestHandler, RequestValidationError, Response, RouteError, RouteUrls,
    Tag, WebSocketLimits, WebSocketOrigins,
};
use tokio::sync::OnceCell;

use crate::dependency::{Dependency, RouteDependency};
use crate::exception::ExceptionHandlers;
use crate::handler::Handler;
use crate::lifespan::Lifespan;
use crate::method_routes::method_routes;
use crate::request_info::RequestInfo;
use crate::resource::Resource;
use crate::response::IntoResponse;
use crate::route::Route;
use crate::router::Router;
use crate::websocket::WebSocketHandler;

/// An app, like FastAPI's `FastAPI`: its routes, state, resources, middleware and docs.
///
/// Handlers are added with [`routes`](Self::routes) and the [`routes!`](crate::routes) macro,
/// or by method with [`get`](Self::get) and the others; a [`Server`](crate::Server) serves the
/// app, and a [`TestClient`](crate::TestClient) tests it. Its OpenAPI document is at
/// `/openapi.json`, with Swagger UI at `/docs` and ReDoc at `/redoc`.
///
/// ```
/// use serde::Serialize;
/// use thermite::{App, Json, Model, RouteError, StatusCode, TestClient, get, routes};
///
/// #[derive(Serialize, Model)]
/// #[model(unknown_fields = "ignore")]
/// struct Message {
///     message: String,
/// }
///
/// #[get("/")]
/// async fn root() -> Json<Message> {
///     Json(Message {
///         message: "Hello World".to_owned(),
///     })
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().title("Greeter").routes(routes![root])
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let client = TestClient::start(app()?).await?;
/// let response = client.get("/").send().await?;
/// assert_eq!(response.status(), StatusCode::OK);
/// assert_eq!(response.text()?, r#"{"message":"Hello World"}"#);
/// client.stop().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct App {
    router: thermite_core::Router,
    lifespan: Lifespan,
    middleware: MiddlewareStack,
    exception_handlers: ExceptionHandlers,
    openapi: OpenApi,
    dependencies: Vec<RouteDependency>,
    // built when the app starts, once every route is added
    docs: OnceCell<Docs>,
    urls: OnceCell<RouteUrls>,
}

impl App {
    /// An app with no routes, titled `Thermite`, version `0.1.0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `value` as state, which handlers, dependencies and resources take as [`State<T>`](crate::State).
    ///
    /// Each type is one piece of state, so a second value of the same type replaces the first.
    #[must_use]
    pub fn state<T: Send + Sync + 'static>(mut self, value: T) -> Self {
        self.lifespan.add_state(value);
        self
    }

    /// The app's title, shown at the top of the docs.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.openapi = self.openapi.title(title);
        self
    }

    /// A short summary of the app, shown under its title.
    #[must_use]
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.openapi = self.openapi.summary(summary);
        self
    }

    /// A description of the app, in Markdown, shown at the top of the docs.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.openapi = self.openapi.description(description);
        self
    }

    /// The app's version, shown beside its title.
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.openapi = self.openapi.version(version);
        self
    }

    /// A URL to the terms of service of the API, like FastAPI's `terms_of_service`.
    #[must_use]
    pub fn terms_of_service(mut self, url: impl Into<String>) -> Self {
        self.openapi = self.openapi.terms_of_service(url);
        self
    }

    /// Who to contact about the API, like FastAPI's `contact`.
    #[must_use]
    pub fn contact(mut self, contact: Contact) -> Self {
        self.openapi = self.openapi.contact(contact);
        self
    }

    /// The API's license, like FastAPI's `license_info`.
    #[must_use]
    pub fn license(mut self, license: License) -> Self {
        self.openapi = self.openapi.license(license);
        self
    }

    /// Describes a tag in the docs, like an entry of FastAPI's `openapi_tags`; the docs list the tags in the order added.
    ///
    /// A tag added again under the same name replaces the first, keeping its place.
    #[must_use]
    pub fn tag(mut self, tag: Tag) -> Self {
        self.openapi = self.openapi.tag(tag);
        self
    }

    /// Lists `server` in the docs after those added before it, like an entry of FastAPI's `servers`, so Swagger UI can send its requests there.
    #[must_use]
    pub fn server(mut self, server: ApiServer) -> Self {
        self.openapi = self.openapi.server(server);
        self
    }

    /// Leaves the [root path](crate::Server::with_root_path) out of the servers in the docs, like FastAPI's `root_path_in_servers=False`.
    #[must_use]
    pub fn without_root_path_in_servers(mut self) -> Self {
        self.openapi = self.openapi.without_root_path_in_servers();
        self
    }

    /// Serves the OpenAPI document at `path` in place of `/openapi.json`.
    #[must_use]
    pub fn openapi_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.openapi_path(path);
        self
    }

    /// Serves Swagger UI at `path` in place of `/docs`.
    #[must_use]
    pub fn docs_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.docs_path(path);
        self
    }

    /// Serves ReDoc at `path` in place of `/redoc`.
    #[must_use]
    pub fn redoc_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.redoc_path(path);
        self
    }

    /// Serves no OpenAPI document, and so neither docs page, which both read it, like FastAPI's `openapi_url=None`.
    #[must_use]
    pub fn without_openapi(mut self) -> Self {
        self.openapi = self.openapi.without_openapi();
        self
    }

    /// Serves no Swagger UI, keeping the OpenAPI document and ReDoc, like FastAPI's `docs_url=None`.
    #[must_use]
    pub fn without_docs(mut self) -> Self {
        self.openapi = self.openapi.without_docs();
        self
    }

    /// Serves no ReDoc, keeping the OpenAPI document and Swagger UI, like FastAPI's `redoc_url=None`.
    #[must_use]
    pub fn without_redoc(mut self) -> Self {
        self.openapi = self.openapi.without_redoc();
        self
    }

    /// Sets how much of a query string or form body any route reads before it refuses the request, and how much of a request its 422 reports.
    ///
    /// Past a count, of query parameters, form fields or files, the request answers 400; past a
    /// size, of a form field or a file, 413; the error limits shorten a 422. A route or router that sets
    /// [its own](Route::input_limits) limit keeps it, and takes every limit it leaves unset from
    /// here, whether this is called before or after the route is added. A limit unset here too
    /// is the default.
    ///
    /// ```
    /// use thermite::{App, InputLimits};
    ///
    /// let app = App::new().input_limits(
    ///     InputLimits::default()
    ///         .with_form_field_limit(20)
    ///         .with_field_size_limit(64 * 1024),
    /// );
    /// ```
    #[must_use]
    pub fn input_limits(mut self, limits: InputLimits) -> Self {
        self.router.set_input_limits(limits);
        self
    }

    /// Sets how large a message any WebSocket route reads, how often it pings the client, and how long the client may stay quiet.
    ///
    /// A route or router that sets [its own](Route::websocket_limits) limit keeps it, and takes
    /// every limit it leaves unset from here, whether this is called before or after the route
    /// is added. A limit unset here too is the default: 1 MiB, a ping every 20 s answered within
    /// 20 s, and 5 minutes without a message from the client.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, RouteError, WebSocketLimits};
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().websocket_limits(
    ///         WebSocketLimits::default()
    ///             .with_message_size_limit(64 * 1024)
    ///             .with_idle_timeout(Duration::from_secs(60)),
    ///     )
    /// }
    /// # assert!(app().is_ok());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::WebSocketTimeoutOutOfRange`] for a timeout of zero or over a year.
    pub fn websocket_limits(mut self, limits: WebSocketLimits) -> Result<Self, RouteError> {
        self.router.set_websocket_limits(limits)?;
        Ok(self)
    }

    /// Sets the pages a browser may open any WebSocket route from, the same origin by default.
    ///
    /// A handshake whose `Origin` is not allowed is refused with 403, as
    /// [`WebSocketOrigins`] describes; one without `Origin`, from a client that is not a
    /// browser, is let through. A route or router that sets [its own](Route::websocket_origins)
    /// keeps those, whether this is called before or after the route is added.
    ///
    /// ```
    /// use thermite::{App, InvalidOrigin, WebSocketOrigins};
    ///
    /// fn app() -> Result<App, InvalidOrigin> {
    ///     // the front-end is served from its own host
    ///     let origins = WebSocketOrigins::listed(["https://app.example.com"])?;
    ///     Ok(App::new().websocket_origins(origins))
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn websocket_origins(mut self, origins: WebSocketOrigins) -> Self {
        self.router.set_websocket_origins(origins);
        self
    }

    /// Adds a middleware, which wraps everything the app answers, the docs and 404s included, as in Starlette.
    ///
    /// The middleware added last runs first.
    #[must_use]
    pub fn middleware(mut self, middleware: impl Middleware) -> Self {
        self.middleware.push(middleware);
        self
    }

    /// Answers every response carrying an error of type `E` with what `handler` makes of it, like FastAPI's `exception_handler`.
    ///
    /// `handler` gets the request and the error, as FastAPI's `(request, exc)`. `E` can be
    /// [`HttpError`](crate::HttpError), [`RequestValidationError`], or an error type of the app's
    /// own that its handlers return. Exception handlers run inside the middleware, which sees the
    /// replaced response, as in Starlette. [`exception_handlers`](crate::exception_handlers)
    /// holds the default ones, to answer as they do.
    ///
    /// ```
    /// use thermite::{App, HttpError, RequestInfo};
    ///
    /// let app = App::new().exception_handler(|request: &RequestInfo, error: &HttpError| {
    ///     (error.status(), format!("{} failed: {error}", request.uri().path()))
    /// });
    /// ```
    #[must_use]
    pub fn exception_handler<E, Output>(
        mut self,
        handler: impl Fn(&RequestInfo, &E) -> Output + Send + Sync + 'static,
    ) -> Self
    where
        E: StdError + Send + Sync + 'static,
        Output: IntoResponse,
    {
        // only the validation error is known to come from every route that reads input
        if TypeId::of::<E>() == TypeId::of::<RequestValidationError>() {
            self.openapi = self.openapi.validation_responses(Output::describe());
        }
        self.exception_handlers.add(handler);
        self
    }

    /// Resolves the dependency `T` with `resolve` in place of its own, like FastAPI's `dependency_overrides`, so a test can swap it for its own.
    ///
    /// It counts wherever `T` is taken, by a handler or by another dependency, and on every
    /// route added before or after it. `resolve` runs once per request in place of
    /// [`resolve`](Dependency::resolve), so `T`'s `Needs` aren't extracted: the state they take
    /// needn't be added, and the credentials a security scheme among them reads aren't checked. [`close`](Dependency::close) still runs on the value it makes, and a
    /// rejection answers as `T`'s would. The docs and the parameters validated stay `T`'s.
    /// A second override of the same `T` replaces the first.
    ///
    /// ```
    /// use thermite::{App, Dependency, Depends, HttpError, State, TestClient, get, routes};
    ///
    /// struct Database;
    ///
    /// #[derive(Clone)]
    /// struct CurrentUser(String);
    ///
    /// impl Dependency for CurrentUser {
    ///     type Needs = State<Database>;
    ///     type Rejection = HttpError;
    ///
    ///     async fn resolve(State(database): State<Database>) -> Result<Self, HttpError> {
    ///         # let _ = database;
    ///         Ok(Self("someone from the database".to_owned()))
    ///     }
    /// }
    ///
    /// #[get("/me")]
    /// async fn read_me(Depends(CurrentUser(name)): Depends<CurrentUser>) -> String {
    ///     name
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// // no Database is added, since nothing resolves CurrentUser through it
    /// let app = App::new()
    ///     .routes(routes![read_me])?
    ///     .dependency_override(|| async { Ok(CurrentUser("tester".to_owned())) });
    /// let client = TestClient::start(app).await?;
    /// let response = client.get("/me").send().await?;
    /// assert_eq!(response.text()?, "tester");
    /// client.stop().await;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn dependency_override<T, Resolved>(
        mut self,
        resolve: impl Fn() -> Resolved + Send + Sync + 'static,
    ) -> Self
    where
        T: Dependency,
        Resolved: Future<Output = Result<T, T::Rejection>> + Send + 'static,
    {
        self.lifespan.override_dependency::<T, _, _>(resolve);
        self
    }

    /// Runs the dependency `T` for every route added after it, its value unused, like `FastAPI(dependencies=[...])`.
    ///
    /// It runs before the dependencies of the routers and the route, and is documented on each
    /// route, as [`Handler::dependency`](crate::Handler::dependency) describes. The docs,
    /// static files and 404s don't run it. A route is set up as it is added, so app
    /// dependencies come before the routes: the app refuses to start, with
    /// [`StartupError::DependencyAfterRoutes`](crate::StartupError::DependencyAfterRoutes),
    /// when one is added after a route it would then not guard.
    ///
    /// ```
    /// use thermite::{App, Dependency, Header, HttpError, Model, RouteError, get, routes};
    /// # use serde::Deserialize;
    ///
    /// #[derive(Deserialize, Model)]
    /// #[model(unknown_fields = "ignore")]
    /// struct KeyHeader {
    ///     x_key: String,
    /// }
    ///
    /// #[derive(Clone)]
    /// struct VerifiedKey;
    ///
    /// impl Dependency for VerifiedKey {
    ///     type Needs = Header<KeyHeader>;
    ///     type Rejection = HttpError;
    ///
    ///     async fn resolve(Header(header): Header<KeyHeader>) -> Result<Self, HttpError> {
    ///         # let _ = header.x_key;
    ///         Ok(Self)
    ///     }
    /// }
    ///
    /// #[get("/items")]
    /// async fn read_items() -> &'static str {
    ///     "the items"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new()
    ///         .dependency::<VerifiedKey>()
    ///         .routes(routes![read_items])
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    pub fn dependency<T: Dependency>(mut self) -> Self {
        let dependency = RouteDependency::of::<T>();
        self.lifespan.note_app_dependency(dependency.name());
        self.dependencies.push(dependency);
        self
    }

    /// Adds a [`Resource`], started before the first request and stopped after the last.
    ///
    /// Resources start in the order added, so each can need the ones before it, and stop in reverse.
    #[must_use]
    pub fn resource<T: Resource>(mut self) -> Self {
        self.lifespan.add_resource::<T>();
        self
    }

    /// Adds `handler` as the route for `method` at `path`.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the route's path or what its handler reads is invalid, or it
    /// matches the same requests as a route already added.
    pub fn route<Function, Extractors>(
        mut self,
        method: Method,
        path: impl Into<String>,
        handler: Function,
    ) -> Result<Self, RouteError>
    where
        Function: Handler<Extractors>,
        Extractors: 'static,
    {
        Route::new(method, path, handler).add_to(
            &mut self.router,
            &mut self.lifespan,
            &self.dependencies,
        )?;
        Ok(self)
    }

    method_routes!(
        ///
        /// # Errors
        ///
        /// Returns a [`RouteError`] as [`route`](Self::route) does.
        Result<Self, RouteError>
    );

    /// Adds `handler` as the WebSocket route at `path`.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the route's path or what its handler reads is invalid, or it
    /// matches the same handshakes as a WebSocket route already added.
    pub fn websocket<Function, Extractors>(
        mut self,
        path: impl Into<String>,
        handler: Function,
    ) -> Result<Self, RouteError>
    where
        Function: WebSocketHandler<Extractors>,
        Extractors: 'static,
    {
        Route::websocket(path, handler).add_to(
            &mut self.router,
            &mut self.lifespan,
            &self.dependencies,
        )?;
        Ok(self)
    }

    /// Adds the routes of handlers written with the route attributes, usually through [`routes!`](crate::routes).
    ///
    /// # Errors
    ///
    /// Returns the [`RouteError`] of the first route that cannot be added.
    pub fn routes(mut self, routes: impl IntoIterator<Item = Route>) -> Result<Self, RouteError> {
        for route in routes {
            route.add_to(&mut self.router, &mut self.lifespan, &self.dependencies)?;
        }
        Ok(self)
    }

    /// Serves `files` under `path`, like mounting Starlette's `StaticFiles`.
    ///
    /// Routes come first wherever they were added, so a mount at `/` serves what no route answers.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the path is invalid or already mounted, or the directory does not exist.
    #[cfg(feature = "static-files")]
    pub fn mount(
        mut self,
        path: impl Into<String>,
        files: StaticFiles,
    ) -> Result<Self, RouteError> {
        self.router.mount(path, files)?;
        Ok(self)
    }

    /// Adds the routes and mounts of `router`, with its prefix, tags and dependencies, like FastAPI's `include_router`.
    ///
    /// # Errors
    ///
    /// Returns the [`RouteError`] of the first route or mount that cannot be added.
    pub fn include_router(self, router: Router) -> Result<Self, RouteError> {
        let parts = router.into_parts();
        if let Some(error) = parts.invalid {
            return Err(error);
        }
        let app = self.routes(parts.routes)?;
        #[cfg(feature = "static-files")]
        let app = parts
            .mounts
            .into_iter()
            .try_fold(app, |app, mount| match mount.invalid {
                Some(error) => Err(error),
                None => app.mount(mount.path, mount.files),
            })?;
        Ok(app)
    }
}

impl Pipeline for App {
    fn middleware_stack(&self) -> &MiddlewareStack {
        &self.middleware
    }

    async fn endpoint(&self, request: Request) -> Response {
        if let Some(response) = self.docs.get().and_then(|docs| docs.respond(&request)) {
            return response;
        }
        // the router takes the request, so a copy is kept for the exception handlers
        let info = (!self.exception_handlers.is_empty()).then(|| RequestInfo::new(&request));
        let response = self.router.handle(request).await;
        self.exception_handlers.handle(info.as_ref(), response)
    }
}

impl RequestHandler for App {
    fn call(
        self: &Arc<Self>,
        mut request: Request,
    ) -> impl Future<Output = Response> + Send + 'static {
        self.lifespan.hand_state_and_overrides_to(&mut request);
        if let Some(urls) = self.urls.get() {
            request.extensions_mut().insert(urls.clone());
        }
        Next::start(self, request)
    }

    fn body_limit(&self, head: &http::request::Parts) -> Option<usize> {
        self.router.body_limit(head)
    }

    // the docs first, since they start nothing that would need stopping when they fail
    async fn startup(&self) -> Result<(), Box<dyn StdError + Send + Sync>> {
        self.docs
            .get_or_try_init(|| async { Docs::new(&self.openapi, &self.router) })
            .await?;
        self.urls.get_or_init(|| async { self.router.urls() }).await;
        Ok(self.lifespan.startup().await?)
    }

    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        self.lifespan.shutdown()
    }
}
