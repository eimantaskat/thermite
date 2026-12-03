use std::any::type_name;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;

use thermite_core::{Arguments, Request, Response, RouteDescription};

use super::Handler;
use crate::dependency::{Dependency, RouteDependency};
use crate::requirements::Requirements;

/// A handler that runs the dependency `T` before its arguments, made by [`Handler::dependency`](crate::Handler::dependency) or, with the `websocket` feature, `WebSocketHandler::dependency`.
///
/// The route it answers runs and documents `T`, beside the dependencies of its routers and the app.
pub struct WithDependency<Function, T> {
    handler: Function,
    // `fn() -> T` keeps the handler Send and Sync whatever `T` is
    dependency: PhantomData<fn() -> T>,
}

impl<Function, T> WithDependency<Function, T> {
    pub(crate) fn new(handler: Function) -> Self {
        Self {
            handler,
            dependency: PhantomData,
        }
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn handler(&self) -> &Function {
        &self.handler
    }
}

impl<Function: Clone, T> Clone for WithDependency<Function, T> {
    fn clone(&self) -> Self {
        Self::new(self.handler.clone())
    }
}

impl<Function: fmt::Debug, T> fmt::Debug for WithDependency<Function, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WithDependency")
            .field("handler", &self.handler)
            .field("dependency", &type_name::<T>())
            .finish()
    }
}

// the route describes and runs it with those of its routers, so the handler only records it
#[diagnostic::do_not_recommend]
impl<Function, T, Extractors> Handler<Extractors> for WithDependency<Function, T>
where
    Function: Handler<Extractors>,
    T: Dependency,
{
    fn describe(&self, description: RouteDescription) -> RouteDescription {
        self.handler.describe(description)
    }

    fn require(requirements: &mut Requirements) {
        Function::require(requirements);
        requirements.add_route_dependency(RouteDependency::of::<T>());
    }

    fn call(
        &self,
        request: Request,
        arguments: Arguments,
    ) -> impl Future<Output = Response> + Send {
        self.handler.call(request, arguments)
    }
}
