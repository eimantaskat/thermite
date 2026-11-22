use std::fmt;

use http::Method;
use thermite_core::{RouteDescription, RouteError};

use crate::dependency::{RouteDependencies, RouteDependency};
use crate::handler::{Handler, HandlerEndpoint, RequestSetup};
use crate::lifespan::Lifespan;
use crate::requirements::Requirements;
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
    // outermost router's first, as in FastAPI
    tags: Vec<String>,
    requirements: Requirements,
    add: AddRoute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Http,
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
            requirements,
            add: Box::new(move |router, description, setup, dependencies| {
                router.websocket(
                    description,
                    WebSocketEndpoint::<_, Extractors>::new(handler, setup, dependencies),
                )
            }),
        }
    }

    /// Adds a tag, listed after those of the routers around the route, like FastAPI's `tags=[...]` on a route.
    ///
    /// This and the other docs settings below are what the route attributes take, such as
    /// `#[get("/items", tags("items"), summary = "Read the items")]`. A WebSocket route is not in
    /// the docs, as in FastAPI, so they change nothing for one.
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

    /// Describes the route's success in the docs in place of `Successful Response`, like FastAPI's `response_description`.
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

    /// Leaves the route out of the docs while still serving it, like FastAPI's `include_in_schema=False`.
    #[must_use]
    pub fn excluded_from_schema(mut self) -> Self {
        self.description = self.description.excluded_from_schema();
        self
    }

    pub(crate) fn nest_in(
        mut self,
        prefix: &str,
        tags: &[String],
        dependencies: &[RouteDependency],
        scopes: &[String],
    ) -> Self {
        self.description = self
            .description
            .with_prefix(prefix)
            .with_scopes_first(scopes.iter().cloned());
        self.tags.splice(0..0, tags.iter().cloned());
        self.requirements.add_route_dependencies_first(dependencies);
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
        let needed_by = shown(self.kind, &description);
        let scope = self.requirements.request_scope();
        if !scope.security_scopes && !description.scopes().is_empty() {
            lifespan.note_unchecked_scopes(&needed_by, description.scopes());
        }
        let setup = RequestSetup::new(scope, description.scopes());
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
