use std::future::Future;
use std::marker::PhantomData;

use thermite_core::{Arguments, Request, RouteDescription, WebSocketDisconnect};

use super::WebSocket;
use crate::arity::for_each_arity;
use crate::dependency::{Outcome, close_all, close_before_response, closing_on_panic};
use crate::extract::FromRequest;
use crate::handler::set_up;
use crate::requirements::{RequestScope, Requirements};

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
}

macro_rules! impl_websocket_handler {
    ($($extractor:ident),*) => {
        impl<Function, Output, $($extractor),*> WebSocketHandler<($($extractor,)*)> for Function
        where
            Function: Fn(WebSocket, $($extractor),*) -> Output + Send + Sync + 'static,
            Output: Future<Output: WebSocketOutput> + Send,
            $($extractor: FromRequest,)*
        {
            fn describe(&self, description: RouteDescription) -> RouteDescription {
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

// a blanket core WebSocketHandler impl over every WebSocketHandler<Extractors> would leave Extractors unconstrained
pub(crate) struct WebSocketEndpoint<Function, Extractors> {
    handler: Function,
    scope: RequestScope,
    extractors: PhantomData<fn() -> Extractors>,
}

impl<Function, Extractors> WebSocketEndpoint<Function, Extractors> {
    pub(crate) fn new(handler: Function, scope: RequestScope) -> Self {
        Self {
            handler,
            scope,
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
        set_up(self.scope, &mut request);
        self.handler.call(request, arguments, socket)
    }
}
