mod with_dependency;
mod with_response;
mod with_scopes;
mod with_status;

use std::any::type_name;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};

use http::StatusCode;
use thermite_core::{
    Arguments, BackgroundTasks, Request, Response, ResponseDescription, RouteDescription,
    RouteHandler, RouteUrls, attach_background_tasks, attach_final_task,
    attach_request_background_tasks, request_background_tasks, response_error,
};
pub use with_dependency::WithDependency;
pub use with_response::WithResponse;
pub use with_scopes::WithScopes;
pub use with_status::WithStatus;

use crate::arity::for_each_arity;
use crate::dependency::{
    Dependency, DependencyCache, Outcome, RouteDependencies, close_before_response,
    closing_on_panic,
};
use crate::extract::FromRequest;
use crate::model::ToSchema;
use crate::requirements::{RequestScope, Requirements};
use crate::response::{IntoResponse, describe_responses, own_status, send_file};
use crate::response_parts::{ResponseParts, add_parts};
use crate::security::SecurityScopes;

// `Extractors` is the tuple of argument types, so one function type can only match one impl
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot handle a route",
    label = "not a handler",
    note = "a handler is an async fn whose arguments implement `FromRequest`, whose output implements `IntoResponse`, and whose future is `Send`",
    note = "a `Json<T>` output also needs `T: ToSchema`, which `#[derive(Model)]` provides"
)]
/// An async function that can answer a route: its arguments are extractors and its output a response.
///
/// It is implemented for every `async fn` of up to 16 arguments that implement
/// [`FromRequest`](crate::FromRequest), returning something that implements
/// [`IntoResponse`](crate::IntoResponse). `Extractors` is the tuple of argument types, which
/// tells the implementations apart.
pub trait Handler<Extractors>: Send + Sync + 'static {
    /// Declares what the handler's arguments read and what its output answers.
    fn describe(&self, description: RouteDescription) -> RouteDescription;

    /// Records what the handler's arguments need.
    fn require(requirements: &mut Requirements);

    /// Extracts the arguments and calls the function, answering a rejection in its place.
    fn call(&self, request: Request, arguments: Arguments)
    -> impl Future<Output = Response> + Send;

    /// Answers with `status` where the handler returns data, like FastAPI's `status_code`.
    ///
    /// The data the handler returns, such as a [`Json`](crate::Json), text or `()`, is sent
    /// with `status`, and the docs list its success there in place of 200. A status the
    /// handler gives itself, with `(StatusCode, body)` or a [`Response`] it builds, is kept, and
    /// so is an error. A status sent without a body, such as 204, is sent without one.
    ///
    /// As in FastAPI, a stream is sent with its own 200, though the docs list it at `status`.
    ///
    /// ```
    /// use thermite::{App, Handler, RouteError, StatusCode};
    ///
    /// async fn create_item() -> &'static str {
    ///     "created"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().post("/items", create_item.status(StatusCode::CREATED))
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    fn status(self, status: StatusCode) -> WithStatus<Self>
    where
        Self: Sized,
    {
        WithStatus::new(self, status)
    }

    /// Runs the dependency `T` before the handler's arguments, its value unused, like FastAPI's `dependencies=` on a route.
    ///
    /// The route checks and documents it as if the handler took a `Depends<T>` it ignores, so
    /// a rejection answers in place of the handler; [`describe`](Handler::describe) leaves it
    /// to the route. Each call adds one more, run in the order
    /// added, after those of the route's routers and of the app. A handler that takes the
    /// value too gets the same one, since a dependency resolves once per request, unless it
    /// resolves [`EachUse`](crate::Resolves::EachUse).
    ///
    /// ```
    /// use thermite::{App, Dependency, Handler, Header, HttpError, Model, RouteError, StatusCode};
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
    ///         if header.x_key == "fake-super-secret-key" {
    ///             Ok(Self)
    ///         } else {
    ///             Err(HttpError::new(StatusCode::BAD_REQUEST, "X-Key header invalid"))
    ///         }
    ///     }
    /// }
    ///
    /// async fn read_reports() -> &'static str {
    ///     "the reports"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().get("/reports", read_reports.dependency::<VerifiedKey>())
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    fn dependency<T: Dependency>(self) -> WithDependency<Self, T>
    where
        Self: Sized,
    {
        WithDependency::new(self)
    }

    /// Requires OAuth2 scopes on the route, like the `scopes` of FastAPI's `Security`, which [`SecurityScopes`] hands to the dependency that checks them.
    ///
    /// The docs list them beside each OAuth2 and OpenID Connect scheme of the route. Unlike
    /// FastAPI, where scopes belong to one dependency, they are the route's, after those of its
    /// routers; a scope already required is not added again. Something the route runs must
    /// take `SecurityScopes` to check them, or the app refuses to start with
    /// [`StartupError::UncheckedScopes`](crate::StartupError::UncheckedScopes). The route
    /// attribute takes them as `scopes("me", "items")`.
    ///
    /// ```
    /// use thermite::{App, Handler, RouteError, SecurityScopes};
    ///
    /// // a real app checks them in the dependency that reads the token, as `SecurityScopes` shows
    /// async fn read_own_items(scopes: SecurityScopes) -> String {
    ///     format!("needs {}", scopes.scope_string())
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().get("/users/me/items", read_own_items.scopes(["me", "items"]))
    /// }
    /// # assert!(app().is_ok());
    /// ```
    #[must_use]
    fn scopes<Scope: Into<String>>(
        self,
        scopes: impl IntoIterator<Item = Scope>,
    ) -> WithScopes<Self>
    where
        Self: Sized,
    {
        WithScopes::new(self, scopes.into_iter().map(Into::into).collect())
    }

    /// Lists a response in the docs that the types cannot show, such as a status chosen at runtime.
    #[must_use]
    fn response(self, status: StatusCode, description: impl Into<String>) -> WithResponse<Self>
    where
        Self: Sized,
    {
        WithResponse::new(self, ResponseDescription::new(status, description))
    }

    /// Lists a response with a body of `Body` in the docs.
    #[must_use]
    fn response_with_body<Body: ToSchema>(
        self,
        status: StatusCode,
        description: impl Into<String>,
    ) -> WithResponse<Self>
    where
        Self: Sized,
    {
        WithResponse::new(
            self,
            ResponseDescription::new(status, description).with_schema(Body::schema()),
        )
    }
}

macro_rules! impl_handler {
    ($($extractor:ident),*) => {
        impl<Function, Output, $($extractor),*> Handler<($($extractor,)*)> for Function
        where
            Function: Fn($($extractor),*) -> Output + Send + Sync + 'static,
            Output: Future<Output: IntoResponse> + Send,
            $($extractor: FromRequest,)*
        {
            // what the handler answers comes first, then what each extractor rejects with
            fn describe(&self, description: RouteDescription) -> RouteDescription {
                let description = match handler_name::<Function>() {
                    Some(name) => description.with_function_name(name),
                    None => description,
                };
                let description = describe_responses::<Output::Output>(description);
                <($($extractor,)*) as FromRequest>::describe(description)
            }

            fn require(requirements: &mut Requirements) {
                <($($extractor,)*) as FromRequest>::require(requirements);
            }

            // each value is named after its type parameter
            #[allow(non_snake_case)]
            fn call(
                &self,
                request: Request,
                arguments: Arguments,
            ) -> impl Future<Output = Response> + Send {
                async move {
                    let answered = async {
                        match <($($extractor,)*) as FromRequest>::from_request(&request, &arguments).await {
                            Ok(($($extractor,)*)) => {
                                let response = self($($extractor),*).await.into_response();
                                let response = send_file(&request, response).await;
                                let outcome = outcome_of(&response);
                                (response, outcome)
                            }
                            Err(rejection) => {
                                let response = send_file(&request, own_status(rejection)).await;
                                (response, Outcome::Failed)
                            }
                        }
                    };
                    let (response, outcome) = closing_on_panic(&request, answered).await;
                    finish(&request, response, outcome).await
                }
            }
        }
    };
}

for_each_arity!(impl_handler);

fn outcome_of(response: &Response) -> Outcome {
    if response_error(response).is_none() {
        Outcome::Succeeded
    } else {
        Outcome::Failed
    }
}

async fn finish(request: &Request, mut response: Response, outcome: Outcome) -> Response {
    // FastAPI drops what a handler that raised set on its response
    if outcome == Outcome::Succeeded {
        add_parts(request, &mut response);
    }
    let (mut response, outcome, after_response) =
        close_before_response(request, response, outcome).await;
    // FastAPI drops the tasks of a handler that raised; the list is finished once the request is dropped
    if outcome == Outcome::Failed {
        return response;
    }
    if let Some(tasks) = request_background_tasks(request) {
        attach_background_tasks(&mut response, tasks);
    }
    // after every task, those added while they run included, as FastAPI closes them after its tasks
    if let Some(closing) = after_response {
        attach_final_task(&mut response, closing);
    }
    response
}

// a fn item's type is named after the function, while a closure or fn pointer has no name of its own
pub(crate) fn handler_name<Function>() -> Option<&'static str> {
    let full = type_name::<Function>();
    let path = full.split('<').next().unwrap_or(full);
    let is_identifier = |segment: &str| {
        !segment.is_empty()
            && segment
                .chars()
                .all(|character| character.is_alphanumeric() || character == '_')
    };
    if path.split("::").all(is_identifier) {
        path.rsplit("::").next()
    } else {
        None
    }
}

// a blanket RouteHandler impl over every Handler<Extractors> would leave Extractors unconstrained
pub(crate) struct HandlerEndpoint<Function, Extractors> {
    handler: Function,
    setup: RequestSetup,
    dependencies: RouteDependencies,
    // `fn() -> Extractors` keeps the endpoint Send and Sync whatever the extractor types are
    extractors: PhantomData<fn() -> Extractors>,
}

impl<Function, Extractors> HandlerEndpoint<Function, Extractors> {
    pub(crate) fn new(
        handler: Function,
        setup: RequestSetup,
        dependencies: RouteDependencies,
    ) -> Self {
        Self {
            handler,
            setup,
            dependencies,
            extractors: PhantomData,
        }
    }
}

impl<Function, Extractors> RouteHandler for HandlerEndpoint<Function, Extractors>
where
    Function: Handler<Extractors>,
    Extractors: 'static,
{
    fn call(
        &self,
        mut request: Request,
        arguments: Arguments,
    ) -> impl Future<Output = Response> + Send {
        self.setup.set_up(&mut request);
        async move {
            match self.dependencies.resolve(&request, &arguments).await {
                Ok(()) => self.handler.call(request, arguments).await,
                Err(rejection) => {
                    let response = send_file(&request, own_status(rejection)).await;
                    finish(&request, response, Outcome::Failed).await
                }
            }
        }
    }
}

// what each request of a route gets before its extractors run
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestSetup {
    scope: RequestScope,
    // only when an extractor reads them and the route requires some
    security_scopes: Option<SecurityScopes>,
    // only when an extractor builds a `RequestInfo`; filled when the app starts
    route_urls: Option<Arc<OnceLock<RouteUrls>>>,
}

impl RequestSetup {
    pub(crate) fn new(
        scope: RequestScope,
        scopes: &[String],
        route_urls: &Arc<OnceLock<RouteUrls>>,
    ) -> Self {
        let security_scopes =
            (scope.security_scopes && !scopes.is_empty()).then(|| SecurityScopes::new(scopes));
        Self {
            scope,
            security_scopes,
            route_urls: scope.route_urls.then(|| Arc::clone(route_urls)),
        }
    }

    // the extractors that use these share one per request, so a dependency resolves once and every task added runs
    pub(crate) fn set_up(&self, request: &mut Request) {
        if self.scope.dependency_cache {
            request.extensions_mut().insert(DependencyCache::default());
        }
        if self.scope.background_tasks {
            attach_request_background_tasks(request, BackgroundTasks::new());
        }
        if self.scope.response_parts {
            request.extensions_mut().insert(ResponseParts::default());
        }
        if let Some(scopes) = &self.security_scopes {
            request.extensions_mut().insert(scopes.clone());
        }
        if let Some(urls) = self.route_urls.as_deref().and_then(OnceLock::get) {
            request.extensions_mut().insert(urls.clone());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::convert::Infallible;
    use std::future::ready;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use http::header::AUTHORIZATION;
    use http::{Method, StatusCode};
    use thermite_core::{Parameter, ResponseDescription, Schema};

    use super::*;
    use crate::dependency::{Dependency, Depends};
    use crate::json::Json;

    fn status(code: StatusCode) -> Response {
        let mut response = Response::default();
        *response.status_mut() = code;
        response
    }

    struct Unauthorized;

    impl IntoResponse for Unauthorized {
        fn describe() -> Vec<ResponseDescription> {
            vec![not_authenticated()]
        }

        fn into_response(self) -> Response {
            StatusCode::UNAUTHORIZED.into_response()
        }
    }

    fn not_authenticated() -> ResponseDescription {
        ResponseDescription::new(StatusCode::UNAUTHORIZED, "Not authenticated")
    }

    struct Token;

    impl FromRequest for Token {
        type Rejection = Unauthorized;

        fn from_request(
            request: &Request,
            _: &Arguments,
        ) -> impl Future<Output = Result<Self, Unauthorized>> + Send {
            let authorized = request.headers().contains_key(AUTHORIZATION);
            ready(if authorized {
                Ok(Self)
            } else {
                Err(Unauthorized)
            })
        }
    }

    #[derive(Clone, Default)]
    struct Runs(Arc<AtomicUsize>);

    // counts its runs in the request's own counter, and suspends once like an extractor waiting on I/O
    struct Counted;

    impl FromRequest for Counted {
        type Rejection = Response;

        async fn from_request(request: &Request, _: &Arguments) -> Result<Self, Response> {
            if let Some(Runs(runs)) = request.extensions().get::<Runs>() {
                runs.fetch_add(1, Ordering::SeqCst);
            }
            tokio::task::yield_now().await;
            Ok(Self)
        }
    }

    struct Limit;

    impl FromRequest for Limit {
        type Rejection = Response;

        fn describe(description: RouteDescription) -> RouteDescription {
            description.parameter(Parameter::query("limit", Schema::integer()))
        }

        fn from_request(
            _: &Request,
            _: &Arguments,
        ) -> impl Future<Output = Result<Self, Response>> + Send {
            ready(Ok(Self))
        }
    }

    struct Offset;

    impl FromRequest for Offset {
        type Rejection = Response;

        fn describe(description: RouteDescription) -> RouteDescription {
            description.parameter(Parameter::query("offset", Schema::integer()).with_default(0))
        }

        fn from_request(
            _: &Request,
            _: &Arguments,
        ) -> impl Future<Output = Result<Self, Response>> + Send {
            ready(Ok(Self))
        }
    }

    #[derive(Clone)]
    struct Audit;

    impl Dependency for Audit {
        type Needs = BackgroundTasks;
        type Rejection = Infallible;

        fn resolve(_: BackgroundTasks) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    fn describe<Function: Handler<Extractors>, Extractors>(handler: &Function) -> RouteDescription {
        handler.describe(RouteDescription::new(Method::GET, "/items"))
    }

    fn request_scope<Function: Handler<Extractors>, Extractors>(_: &Function) -> RequestScope {
        let mut requirements = Requirements::default();
        Function::require(&mut requirements);
        requirements.request_scope()
    }

    #[test]
    fn sets_up_nothing_per_request_for_extractors_that_share_nothing() {
        let scope = request_scope(&|_: Offset, _: Limit| async { Response::default() });

        assert_eq!(scope, RequestScope::default());
    }

    #[test]
    fn sets_up_what_a_dependency_and_what_it_needs_share() {
        let scope = request_scope(&|_: Offset, _: Depends<Audit>, _: ResponseParts| async {
            Response::default()
        });

        assert_eq!(
            scope,
            RequestScope {
                dependency_cache: true,
                background_tasks: true,
                security_scopes: false,
                response_parts: true,
                route_urls: false,
            }
        );
    }

    #[test]
    fn hands_the_route_scopes_only_to_a_route_that_reads_them() {
        let reads = request_scope(&|_: SecurityScopes| async { Response::default() });
        let scopes = ["me".to_owned()];
        let mut request = Request::default();

        RequestSetup::new(reads, &scopes, &Arc::default()).set_up(&mut request);
        assert_eq!(
            request.extensions().get::<SecurityScopes>(),
            Some(&SecurityScopes::new(&scopes))
        );
        let mut unread = Request::default();
        RequestSetup::new(RequestScope::default(), &scopes, &Arc::default()).set_up(&mut unread);
        assert!(unread.extensions().get::<SecurityScopes>().is_none());
        let mut none = Request::default();
        RequestSetup::new(reads, &[], &Arc::default()).set_up(&mut none);
        assert!(none.extensions().get::<SecurityScopes>().is_none());
    }

    #[test]
    fn describes_what_each_extractor_declares_in_argument_order() {
        let description = describe(&|_: Offset, _: Token, _: Limit| async { Response::default() });

        assert_eq!(
            description,
            RouteDescription::new(Method::GET, "/items")
                .parameter(Parameter::query("offset", Schema::integer()).with_default(0))
                .parameter(Parameter::query("limit", Schema::integer()))
                .response(not_authenticated())
        );
    }

    #[test]
    fn describes_what_the_handler_answers_before_what_its_extractors_reject_with() {
        let description = describe(&|_: Token| async { Json(1_i64) });

        assert_eq!(
            description,
            RouteDescription::new(Method::GET, "/items")
                .response(
                    ResponseDescription::success(StatusCode::OK).with_schema(Schema::integer())
                )
                .response(not_authenticated())
        );
    }

    #[test]
    fn adds_responses_by_hand_after_what_the_types_show_in_the_order_written() {
        let handler = (|_: Token| async { Json(1_i64) })
            .response(StatusCode::NOT_FOUND, "Item not found")
            .response_with_body::<String>(StatusCode::CONFLICT, "Taken");

        assert_eq!(
            describe(&handler),
            RouteDescription::new(Method::GET, "/items")
                .response(
                    ResponseDescription::success(StatusCode::OK).with_schema(Schema::integer())
                )
                .response(not_authenticated())
                .response(ResponseDescription::new(
                    StatusCode::NOT_FOUND,
                    "Item not found"
                ))
                .response(
                    ResponseDescription::new(StatusCode::CONFLICT, "Taken")
                        .with_schema(Schema::string())
                )
        );
    }

    async fn read_items() {}

    #[test]
    fn a_handler_with_responses_added_keeps_the_name_of_its_function() {
        let handler = read_items.response(StatusCode::NOT_FOUND, "Missing");

        assert_eq!(
            describe(&handler),
            RouteDescription::new(Method::GET, "/items")
                .with_function_name("read_items")
                .response(ResponseDescription::success(StatusCode::OK))
                .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
        );
    }

    // type_name's format may change between compilers, so this pins it on each toolchain bump
    #[test]
    fn names_a_function_handler_after_the_function_only() {
        let closure = || async {};
        let pointer: fn() -> std::future::Ready<()> = || ready(());

        assert_eq!(name_of(&read_items), Some("read_items"));
        assert_eq!(name_of(&closure), None);
        assert_eq!(name_of(&pointer), None);
    }

    fn name_of<Function>(_: &Function) -> Option<&'static str> {
        handler_name::<Function>()
    }

    #[test]
    fn a_handler_without_extractors_declares_nothing() {
        let description = describe(&|| async { Response::default() });

        assert_eq!(description, RouteDescription::new(Method::GET, "/items"));
    }

    #[tokio::test]
    async fn calls_the_handler_once_every_extractor_succeeds() {
        let handler = |_: Token| async { status(StatusCode::OK) };
        let mut request = Request::default();
        request
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer x".parse().unwrap());

        let response = Handler::call(&handler, request, Arguments::default()).await;

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn answers_with_the_first_rejection_and_runs_nothing_after_it() {
        let handler_runs = Arc::new(AtomicUsize::new(0));
        let handler = {
            let handler_runs = Arc::clone(&handler_runs);
            move |_: Counted, _: Token, _: Counted| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { status(StatusCode::OK) }
            }
        };

        let extractor_runs = Runs::default();
        let mut request = Request::default();
        request.extensions_mut().insert(extractor_runs.clone());

        let response = Handler::call(&handler, request, Arguments::default()).await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(extractor_runs.0.load(Ordering::SeqCst), 1);
        assert_eq!(handler_runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn accepts_handlers_with_up_to_sixteen_extractors() {
        #[allow(clippy::too_many_arguments)] // the point of the test is the argument count
        async fn sixteen(
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Limit,
            _: Offset,
        ) -> Response {
            status(StatusCode::OK)
        }

        let response = Handler::call(&sixteen, Request::default(), Arguments::default()).await;

        assert_eq!(response.status(), StatusCode::OK);
    }
}
