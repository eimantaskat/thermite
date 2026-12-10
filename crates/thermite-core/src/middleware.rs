use std::fmt;
use std::future::Future;
use std::sync::Arc;

use crate::handler::{BoxedResponseFuture, Request, Response};
use crate::handshake::is_handshake;

mod cors;
#[cfg(feature = "gzip")]
mod gzip;
mod host_patterns;
mod https_redirect;
mod security_headers;
mod trusted_host;
mod vary;
mod whole_body;

pub use cors::{CorsMiddleware, CorsMiddlewareBuilder, InvalidCors};
#[cfg(feature = "gzip")]
pub use gzip::GZipMiddleware;
pub use host_patterns::InvalidHostPattern;
pub use https_redirect::{Hsts, HttpsRedirectMiddleware, InvalidHsts};
pub use security_headers::{
    ContentSecurityPolicy, FrameOptions, InvalidContentSecurityPolicy, ReferrerPolicy,
    SecurityHeadersMiddleware,
};
pub use trusted_host::TrustedHostMiddleware;
pub use whole_body::{RequestBodyError, read_whole_body};

/// Code that runs around every request, like a FastAPI `http` middleware.
///
/// A closure taking the request and [`Next`] is one. It calls [`Next::run`] to pass the request
/// on, and may change the request before and the response after, or answer by itself.
/// WebSocket handshakes skip a middleware, as they skip FastAPI's `http` middleware, unless it
/// [runs on handshakes](Self::runs_on_handshakes).
pub trait Middleware: Send + Sync + 'static {
    /// Answers `request`, calling `next` to pass it on.
    fn call(&self, request: Request, next: Next) -> impl Future<Output = Response> + Send;

    /// Whether WebSocket handshakes pass through this middleware too, as through a Starlette ASGI middleware such as `TrustedHostMiddleware`; `false` by default.
    ///
    /// A response other than the `101` a WebSocket route answers denies the handshake.
    fn runs_on_handshakes(&self) -> bool {
        false
    }
}

impl<Function, Output> Middleware for Function
where
    Function: Fn(Request, Next) -> Output + Send + Sync + 'static,
    Output: Future<Output = Response> + Send,
{
    fn call(&self, request: Request, next: Next) -> impl Future<Output = Response> + Send {
        self(request, next)
    }
}

/// The middleware of an app, in the order added; as in FastAPI, the one added last runs first.
#[derive(Default)]
pub struct MiddlewareStack(Vec<Box<dyn BoxedMiddleware>>);

impl MiddlewareStack {
    /// A stack with no middleware.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `middleware`, which runs before those already added.
    pub fn push(&mut self, middleware: impl Middleware) {
        self.0.push(Box::new(middleware));
    }
}

impl fmt::Debug for MiddlewareStack {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MiddlewareStack")
            .field("len", &self.0.len())
            .finish()
    }
}

/// What a front-end's app implements so [`Next`] can run it: its middleware, and the endpoint they lead to.
pub trait Pipeline: Send + Sync + 'static {
    /// The middleware to run, in the order added.
    fn middleware_stack(&self) -> &MiddlewareStack;

    /// Answers a request that has passed every middleware.
    fn endpoint(&self, request: Request) -> impl Future<Output = Response> + Send;
}

/// The rest of the pipeline after a middleware: the middleware still to run, then the endpoint.
///
/// It owns what it runs, so a middleware can keep it or move it to another task.
pub struct Next {
    pipeline: Arc<dyn BoxedPipeline>,
    remaining: usize,
    handshake: bool,
}

impl Next {
    /// Runs `request` through the whole of `pipeline`.
    pub fn start(
        pipeline: &Arc<impl Pipeline>,
        request: Request,
    ) -> impl Future<Output = Response> + Send + 'static {
        let next = Self {
            pipeline: Arc::clone(pipeline) as Arc<dyn BoxedPipeline>,
            remaining: pipeline.middleware_stack().0.len(),
            handshake: is_handshake(&request),
        };
        next.run(request)
    }

    /// Passes `request` to the next middleware, or to the endpoint after the last one.
    pub async fn run(mut self, request: Request) -> Response {
        let pipeline = Arc::clone(&self.pipeline);
        let stack = pipeline
            .middleware_stack()
            .0
            .get(..self.remaining)
            .unwrap_or_default();
        // like FastAPI's http middleware, which never sees a WebSocket
        let next = stack
            .iter()
            .enumerate()
            .rev()
            .find(|(_, middleware)| !self.handshake || middleware.runs_on_handshakes_boxed());
        match next {
            Some((index, middleware)) => {
                self.remaining = index;
                middleware.call_boxed(request, self).await
            }
            None => pipeline.endpoint_boxed(request).await,
        }
    }
}

impl fmt::Debug for Next {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Next")
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

// Middleware and Pipeline return impl Future, which rules out dyn, so storage goes through these
trait BoxedMiddleware: Send + Sync + 'static {
    fn call_boxed(&self, request: Request, next: Next) -> BoxedResponseFuture<'_>;

    fn runs_on_handshakes_boxed(&self) -> bool;
}

impl<Inner: Middleware> BoxedMiddleware for Inner {
    fn call_boxed(&self, request: Request, next: Next) -> BoxedResponseFuture<'_> {
        Box::pin(self.call(request, next))
    }

    fn runs_on_handshakes_boxed(&self) -> bool {
        self.runs_on_handshakes()
    }
}

trait BoxedPipeline: Send + Sync + 'static {
    fn middleware_stack(&self) -> &MiddlewareStack;

    fn endpoint_boxed(&self, request: Request) -> BoxedResponseFuture<'_>;
}

impl<Inner: Pipeline> BoxedPipeline for Inner {
    fn middleware_stack(&self) -> &MiddlewareStack {
        Pipeline::middleware_stack(self)
    }

    fn endpoint_boxed(&self, request: Request) -> BoxedResponseFuture<'_> {
        Box::pin(self.endpoint(request))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::ready;
    use std::sync::Mutex;

    use bytes::Bytes;
    use http::StatusCode;

    use super::*;

    struct Recording {
        middleware: MiddlewareStack,
        events: Arc<Mutex<Vec<String>>>,
    }

    impl Recording {
        fn new() -> Self {
            Self {
                middleware: MiddlewareStack::new(),
                events: Arc::default(),
            }
        }

        fn record(events: &Mutex<Vec<String>>, event: impl Into<String>) {
            events.lock().unwrap().push(event.into());
        }

        fn wrap(&mut self, name: &'static str) {
            let events = Arc::clone(&self.events);
            self.middleware.push(move |request: Request, next: Next| {
                let events = Arc::clone(&events);
                async move {
                    Self::record(&events, format!("{name} before"));
                    let response = next.run(request).await;
                    Self::record(&events, format!("{name} after"));
                    response
                }
            });
        }
    }

    impl Pipeline for Recording {
        fn middleware_stack(&self) -> &MiddlewareStack {
            &self.middleware
        }

        fn endpoint(&self, request: Request) -> impl Future<Output = Response> + Send {
            Self::record(&self.events, "endpoint");
            ready(Response::new(request.uri().path().to_owned().into()))
        }
    }

    fn request(path: &str) -> Request {
        http::Request::builder()
            .uri(path)
            .body(Bytes::new())
            .unwrap()
    }

    #[tokio::test]
    async fn runs_the_middleware_added_last_first() {
        let mut pipeline = Recording::new();
        pipeline.wrap("inner");
        pipeline.wrap("outer");
        let pipeline = Arc::new(pipeline);

        let response = Next::start(&pipeline, request("/items")).await;

        assert_eq!(response.body().as_bytes().unwrap(), "/items");
        assert_eq!(
            *pipeline.events.lock().unwrap(),
            [
                "outer before",
                "inner before",
                "endpoint",
                "inner after",
                "outer after"
            ]
        );
    }

    struct OnHandshakes;

    impl Middleware for OnHandshakes {
        async fn call(&self, request: Request, next: Next) -> Response {
            let mut response = next.run(request).await;
            response
                .headers_mut()
                .insert("x-seen", http::HeaderValue::from_static("yes"));
            response
        }

        fn runs_on_handshakes(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn a_handshake_passes_only_the_middleware_that_runs_on_handshakes() {
        let mut pipeline = Recording::new();
        pipeline.wrap("inner");
        pipeline.middleware.push(OnHandshakes);
        pipeline.wrap("outer");
        let pipeline = Arc::new(pipeline);
        let handshake = http::Request::builder()
            .uri("/chat")
            .header(http::header::CONNECTION, "upgrade")
            .header(http::header::UPGRADE, "websocket")
            .body(Bytes::new())
            .unwrap();

        let response = Next::start(&pipeline, handshake).await;
        let plain = Next::start(&pipeline, request("/items")).await;

        assert_eq!(response.headers()["x-seen"], "yes");
        assert_eq!(plain.headers()["x-seen"], "yes");
        assert_eq!(
            *pipeline.events.lock().unwrap(),
            [
                "endpoint",
                "outer before",
                "inner before",
                "endpoint",
                "inner after",
                "outer after"
            ]
        );
    }

    #[tokio::test]
    async fn a_middleware_can_answer_without_calling_next() {
        let mut pipeline = Recording::new();
        pipeline.wrap("inner");
        pipeline
            .middleware
            .push(|_request: Request, _next: Next| async {
                let mut response = Response::default();
                *response.status_mut() = StatusCode::UNAUTHORIZED;
                response
            });
        let pipeline = Arc::new(pipeline);

        let response = Next::start(&pipeline, request("/items")).await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(pipeline.events.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn next_can_run_on_another_task_and_change_the_request() {
        let mut pipeline = Recording::new();
        pipeline
            .middleware
            .push(|request: Request, next: Next| async move {
                let (mut parts, body) = request.into_parts();
                parts.uri = "/rewritten".parse().unwrap();
                let request = Request::from_parts(parts, body);
                tokio::spawn(next.run(request)).await.unwrap()
            });
        let pipeline = Arc::new(pipeline);

        let response = Next::start(&pipeline, request("/items")).await;

        assert_eq!(response.body().as_bytes().unwrap(), "/rewritten");
    }

    #[tokio::test]
    async fn debug_output_counts_the_middleware_and_what_is_left_to_run() {
        let mut pipeline = Recording::new();
        pipeline.wrap("inner");
        pipeline
            .middleware
            .push(|_request: Request, next: Next| async move {
                Response::new(format!("{next:?}").into())
            });
        let shown_stack = format!("{:?}", pipeline.middleware);

        let response = Next::start(&Arc::new(pipeline), request("/")).await;

        assert_eq!(shown_stack, "MiddlewareStack { len: 2 }");
        assert_eq!(
            response.body().as_bytes().unwrap(),
            "Next { remaining: 1, .. }"
        );
    }
}
