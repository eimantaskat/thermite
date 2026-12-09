use std::error::Error;
use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;

use crate::arguments::Arguments;
use crate::body::Body;
use crate::request_body::BodyReading;

/// A request, with its whole body read, or none for a multipart form a [`Router`](crate::Router) reads as it arrives.
pub type Request = http::Request<Bytes>;
/// A response, whose body may be streamed.
pub type Response = http::Response<Body>;

/// What a [`Server`](crate::Server) serves: anything that answers a request, with an optional startup and shutdown.
///
/// A closure from [`Request`] to a future of [`Response`] is one.
pub trait RequestHandler: Send + Sync + 'static {
    /// Answers `request`.
    ///
    /// The server holds the handler in an `Arc`, which a `'static` future, such as a middleware's
    /// [`Next`](crate::Next), can keep.
    fn call(self: &Arc<Self>, request: Request) -> impl Future<Output = Response> + Send + 'static;

    /// How the server reads the body of the request with this head, asked before reading it.
    ///
    /// The default reads it whole within the server's own limit, as set by
    /// [`Server::with_body_limit`](crate::Server::with_body_limit). A [`Router`](crate::Router)
    /// answers with the limit of the route the request matches, and has a multipart form read
    /// as it arrives, so a handler wrapping a router forwards this to it, or the routes' own
    /// limits are not used and every form is read whole first.
    fn body_reading(&self, _head: &http::request::Parts) -> BodyReading {
        BodyReading::default()
    }

    /// Runs before the server accepts connections; if it fails, the server serves nothing.
    fn startup(&self) -> impl Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send {
        ready(Ok(()))
    }

    /// Runs once every connection is closed, and only after a successful startup.
    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        ready(())
    }
}

impl<Function, Output> RequestHandler for Function
where
    Function: Fn(Request) -> Output + Send + Sync + 'static,
    Output: Future<Output = Response> + Send + 'static,
{
    fn call(self: &Arc<Self>, request: Request) -> impl Future<Output = Response> + Send + 'static {
        self(request)
    }
}

/// What a route of a [`Router`](crate::Router) calls, with the request and its validated [`Arguments`].
///
/// A closure from both to a future of [`Response`] is one.
pub trait RouteHandler: Send + Sync + 'static {
    /// Answers `request`, given the arguments validated from it.
    fn call(&self, request: Request, arguments: Arguments)
    -> impl Future<Output = Response> + Send;
}

impl<Function, Output> RouteHandler for Function
where
    Function: Fn(Request, Arguments) -> Output + Send + Sync + 'static,
    Output: Future<Output = Response> + Send,
{
    fn call(
        &self,
        request: Request,
        arguments: Arguments,
    ) -> impl Future<Output = Response> + Send {
        self(request, arguments)
    }
}

pub(crate) type BoxedResponseFuture<'handler> =
    Pin<Box<dyn Future<Output = Response> + Send + 'handler>>;

// RouteHandler returns impl Future, which rules out dyn RouteHandler, so storage goes through this
pub(crate) trait Endpoint: Send + Sync + 'static {
    fn call_boxed(&self, request: Request, arguments: Arguments) -> BoxedResponseFuture<'_>;
}

impl<Handler: RouteHandler> Endpoint for Handler {
    fn call_boxed(&self, request: Request, arguments: Arguments) -> BoxedResponseFuture<'_> {
        Box::pin(self.call(request, arguments))
    }
}
