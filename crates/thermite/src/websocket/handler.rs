use std::future::Future;
use std::marker::PhantomData;

use thermite_core::{Arguments, Request, RouteDescription, WebSocketDisconnect};

use super::WebSocket;
use crate::arity::for_each_arity;
use crate::dependency::{
    Dependency, Outcome, RouteDependencies, RouteDependency, close_all, close_before_response,
    closing_on_panic,
};
use crate::extract::FromRequest;
use crate::handler::{RequestSetup, WithDependency, WithScopes, handler_name};
use crate::requirements::Requirements;

/// What a WebSocket handler may return: `()`, or `Result<(), WebSocketDisconnect>`.
///
/// A disconnect that ends the handler through `?` is how a WebSocket usually ends, as in Starlette.
pub trait WebSocketOutput {
    /// How the handler ended, which the dependencies get when they close.
    fn outcome(&self) -> Outcome;
}

impl WebSocketOutput for () {
    fn outcome(&self) -> Outcome {
        Outcome::Succeeded
    }
}

// FastAPI throws the disconnect into the dependencies too
impl WebSocketOutput for Result<(), WebSocketDisconnect> {
    fn outcome(&self) -> Outcome {
        match self {
            Ok(()) => Outcome::Succeeded,
            Err(_) => Outcome::Failed,
        }
    }
}

#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot handle a WebSocket route",
    label = "not a WebSocket handler",
    note = "a WebSocket handler is an async fn taking a `WebSocket` first, then arguments that implement `FromRequest`, and returning `()` or `Result<(), WebSocketDisconnect>`"
)]
/// An async function that can handle a WebSocket route: it takes a [`WebSocket`](crate::WebSocket) first, then extractors.
///
/// The extractors read from the handshake, so a handler can take path and query parameters,
/// headers, cookies and dependencies, but not a body.
pub trait WebSocketHandler<Extractors>: Send + Sync + 'static {
    /// Declares what the handler's extractors read.
    fn describe(&self, description: RouteDescription) -> RouteDescription;

    /// Records what the handler's extractors need.
    fn require(requirements: &mut Requirements);

    /// Extracts the arguments and runs the handler on the socket.
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: thermite_core::WebSocket,
    ) -> impl Future<Output = ()> + Send;

    /// Runs the dependency `T` on the handshake before the handler's arguments, its value unused, as [`Handler::dependency`](crate::Handler::dependency) does over HTTP.
    #[must_use]
    fn dependency<T: Dependency>(self) -> WithDependency<Self, T>
    where
        Self: Sized,
    {
        WithDependency::new(self)
    }

    /// Requires OAuth2 scopes on the route, as [`Handler::scopes`](crate::Handler::scopes) does over HTTP.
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
}

macro_rules! impl_websocket_handler {
    ($($extractor:ident),*) => {
        impl<Function, Output, $($extractor),*> WebSocketHandler<($($extractor,)*)> for Function
        where
            Function: Fn(WebSocket, $($extractor),*) -> Output + Send + Sync + 'static,
            Output: Future<Output: WebSocketOutput> + Send,
            $($extractor: FromRequest,)*
        {
            // named after the function, as an HTTP handler is, so url_for finds it
            fn describe(&self, description: RouteDescription) -> RouteDescription {
                let description = match handler_name::<Function>() {
                    Some(name) => description.with_name(name),
                    None => description,
                };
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
                socket: thermite_core::WebSocket,
            ) -> impl Future<Output = ()> + Send {
                async move {
                    let session = async {
                        match <($($extractor,)*) as FromRequest>::from_request(&request, &arguments).await {
                            Ok(($($extractor,)*)) => {
                                let outcome = self(WebSocket(socket), $($extractor),*).await.outcome();
                                close_all(&request, outcome).await;
                            }
                            // like an HTTPException raised by a dependency before accepting
                            // as over HTTP, a dependency failing to close answers in place of the rejection
                            Err(rejection) => {
                                let (denial, _, _) =
                                    close_before_response(&request, rejection, Outcome::Failed).await;
                                socket.deny(denial);
                            }
                        }
                    };
                    closing_on_panic(&request, session).await;
                }
            }
        }
    };
}

for_each_arity!(impl_websocket_handler);

// the route describes and runs it with those of its routers, so the handler only records it
#[diagnostic::do_not_recommend]
impl<Function, T, Extractors> WebSocketHandler<Extractors> for WithDependency<Function, T>
where
    Function: WebSocketHandler<Extractors>,
    T: Dependency,
{
    fn describe(&self, description: RouteDescription) -> RouteDescription {
        self.handler().describe(description)
    }

    fn require(requirements: &mut Requirements) {
        Function::require(requirements);
        requirements.add_route_dependency(RouteDependency::of::<T>());
    }

    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: thermite_core::WebSocket,
    ) -> impl Future<Output = ()> + Send {
        self.handler().call(request, arguments, socket)
    }
}

#[diagnostic::do_not_recommend]
impl<Function, Extractors> WebSocketHandler<Extractors> for WithScopes<Function>
where
    Function: WebSocketHandler<Extractors>,
{
    fn describe(&self, description: RouteDescription) -> RouteDescription {
        self.add_scopes(self.handler().describe(description))
    }

    fn require(requirements: &mut Requirements) {
        Function::require(requirements);
    }

    fn call(
        &self,
        request: Request,
        arguments: Arguments,
        socket: thermite_core::WebSocket,
    ) -> impl Future<Output = ()> + Send {
        self.handler().call(request, arguments, socket)
    }
}

// a blanket core WebSocketHandler impl over every WebSocketHandler<Extractors> would leave Extractors unconstrained
pub(crate) struct WebSocketEndpoint<Function, Extractors> {
    handler: Function,
    setup: RequestSetup,
    dependencies: RouteDependencies,
    extractors: PhantomData<fn() -> Extractors>,
}

impl<Function, Extractors> WebSocketEndpoint<Function, Extractors> {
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

impl<Function, Extractors> thermite_core::WebSocketHandler
    for WebSocketEndpoint<Function, Extractors>
where
    Function: WebSocketHandler<Extractors>,
    Extractors: 'static,
{
    fn call(
        &self,
        mut request: Request,
        arguments: Arguments,
        socket: thermite_core::WebSocket,
    ) -> impl Future<Output = ()> + Send {
        self.setup.set_up(&mut request);
        async move {
            match self.dependencies.resolve(&request, &arguments).await {
                Ok(()) => self.handler.call(request, arguments, socket).await,
                Err(rejection) => {
                    let (denial, _, _) =
                        close_before_response(&request, rejection, Outcome::Failed).await;
                    socket.deny(denial);
                }
            }
        }
    }
}
