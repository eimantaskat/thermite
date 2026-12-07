use std::any::type_name;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use thermite_core::{Arguments, Request, Response, RouteDescription};

use super::close::closing_on_panic;
use super::{Dependency, Depends, describe_dependency};
use crate::extract::FromRequest;
use crate::requirements::Requirements;

type Resolving<'a> = Pin<Box<dyn Future<Output = Result<(), Response>> + Send + 'a>>;

// a dependency on a route, router or app, run for its checks alone; its value stays in the cache for the handler, unless it resolves for each use
#[derive(Clone, Copy)]
pub(crate) struct RouteDependency {
    name: &'static str,
    describe: fn(RouteDescription) -> RouteDescription,
    require: fn(&mut Requirements),
    resolve: for<'a> fn(&'a Request, &'a Arguments) -> Resolving<'a>,
}

impl RouteDependency {
    pub(crate) fn of<T: Dependency>() -> Self {
        Self {
            name: type_name::<T>(),
            describe: describe_dependency::<T>,
            require: <Depends<T> as FromRequest>::require,
            resolve: resolve::<T>,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        self.name
    }

    // ahead of what the handler declares, in the order they run, as they run before its arguments
    pub(crate) fn describe_all(
        dependencies: &[Self],
        description: RouteDescription,
    ) -> RouteDescription {
        description.dependencies_first(dependencies.iter().map(|dependency| dependency.describe))
    }

    pub(crate) fn require(self, requirements: &mut Requirements) {
        (self.require)(requirements);
    }
}

fn resolve<'a, T: Dependency>(request: &'a Request, arguments: &'a Arguments) -> Resolving<'a> {
    Box::pin(async move {
        Depends::<T>::from_request(request, arguments)
            .await
            .map(drop)
    })
}

impl fmt::Debug for RouteDependency {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

// a route's, outermost first, which its endpoint runs before the handler so no handler can skip them
#[derive(Debug, Clone, Default)]
pub(crate) struct RouteDependencies(Arc<[RouteDependency]>);

impl RouteDependencies {
    pub(crate) fn new(dependencies: Vec<RouteDependency>) -> Self {
        Self(dependencies.into())
    }

    // a panic closes those already resolved, as one in the handler does
    #[allow(clippy::result_large_err)] // the Result every FromRequest returns, matched at once by the endpoint
    pub(crate) async fn resolve(
        &self,
        request: &Request,
        arguments: &Arguments,
    ) -> Result<(), Response> {
        if self.0.is_empty() {
            return Ok(());
        }
        closing_on_panic(request, async {
            for dependency in self.0.iter() {
                (dependency.resolve)(request, arguments).await?;
            }
            Ok(())
        })
        .await
    }
}
