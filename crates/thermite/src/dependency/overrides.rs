use std::any::TypeId;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use thermite_core::{Request, Response};

use super::Dependency;
use crate::response::IntoResponse;
use crate::type_map::TypeMap;

type Resolving<T> = Pin<Box<dyn Future<Output = Result<T, Response>> + Send>>;

type Override<T> = Box<dyn Fn() -> Resolving<T> + Send + Sync>;

// what resolves a dependency in place of its own resolve, by the dependency's type
#[derive(Clone, Default)]
pub(crate) struct DependencyOverrides(TypeMap);

impl DependencyOverrides {
    pub(crate) fn insert<T, Resolve, Resolved>(&mut self, resolve: Resolve)
    where
        T: Dependency,
        Resolve: Fn() -> Resolved + Send + Sync + 'static,
        Resolved: Future<Output = Result<T, T::Rejection>> + Send + 'static,
    {
        let resolve: Override<T> = Box::new(move || {
            let resolving = resolve();
            Box::pin(async move { resolving.await.map_err(IntoResponse::into_response) })
        });
        self.0.insert::<T>(Arc::new(resolve));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains(&self, id: TypeId) -> bool {
        self.0.contains(id)
    }

    // None when nothing overrides T, or the app handed this request no overrides
    pub(crate) fn resolve<T: Dependency>(request: &Request) -> Option<Resolving<T>> {
        let overrides = request.extensions().get::<Arc<Self>>()?;
        overrides
            .0
            .get::<T>()?
            .downcast_ref::<Override<T>>()
            .map(|resolve| resolve())
    }
}

impl fmt::Debug for DependencyOverrides {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}
