mod close;
mod overrides;
mod route_dependencies;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::future::Future;
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use thermite_core::{Arguments, Request, Response, RouteDescription};

use crate::extract::{FromRequest, describe_extractor};
use crate::requirements::Requirements;
use crate::response::{IntoResponse, describe_failures};

#[cfg(feature = "websocket")]
pub(crate) use close::close_all;
use close::{Close, Pending};
pub(crate) use close::{close_before_response, closing_on_panic};
pub(crate) use overrides::DependencyOverrides;
pub(crate) use route_dependencies::{RouteDependencies, RouteDependency};

/// A value worked out from the request before the handler runs, like a FastAPI dependency.
///
/// A handler or another dependency takes it as [`Depends<T>`]. It runs once per request
/// however many take it, unless [`RESOLVES`](Dependency::RESOLVES) says otherwise, and what it
/// reads from the request shows in the docs as the route's.
///
/// Like a FastAPI dependency with `yield`, it can clean up after the handler in
/// [`close`](Dependency::close), such as to commit or roll back a transaction. A test can
/// swap its [`resolve`](Dependency::resolve) for its own with
/// [`App::dependency_override`](crate::App::dependency_override).
///
/// ```
/// use serde::Deserialize;
/// use thermite::{Dependency, Depends, HttpError, Model, Query, StatusCode, get};
///
/// #[derive(Deserialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct PageQuery {
///     #[model(default = 1)]
///     page: i64,
/// }
///
/// #[derive(Clone)]
/// struct Page(i64);
///
/// impl Dependency for Page {
///     type Needs = Query<PageQuery>;
///     type Rejection = HttpError;
///
///     async fn resolve(Query(query): Query<PageQuery>) -> Result<Self, HttpError> {
///         if query.page < 1 {
///             return Err(HttpError::new(StatusCode::BAD_REQUEST, "page starts at 1"));
///         }
///         Ok(Self(query.page))
///     }
/// }
///
/// #[get("/items")]
/// async fn read_items(Depends(Page(page)): Depends<Page>) -> String {
///     format!("page {page}")
/// }
/// ```
pub trait Dependency: Clone + Send + 'static {
    /// What it reads: any extractor, such as [`Query`](crate::Query) or another [`Depends`], or a tuple of them.
    type Needs: FromRequest;
    /// What it answers when it fails, in place of the handler's response.
    type Rejection: IntoResponse;

    /// Whether [`close`](Dependency::close) runs, and when after a handler that succeeded, like FastAPI's `scope`.
    ///
    /// [`Closes::Never`] by default, so a dependency without a `close` costs nothing after the
    /// handler and its value is dropped once the handler's copies are. A dependency that
    /// writes a `close` sets this too, or its `close` never runs.
    const CLOSES: Closes = Closes::Never;

    /// Whether it runs once per request or again for each extractor that takes it, like FastAPI's `use_cache`.
    ///
    /// [`Resolves::OncePerRequest`] by default, so everything that takes it shares one value.
    /// With [`Resolves::EachUse`] each [`Depends`] resolves its own, never shared with another
    /// and, when the dependency closes, closed on its own, the last resolved first; an
    /// override runs again for each too.
    ///
    /// ```
    /// use std::time::{SystemTime, UNIX_EPOCH};
    ///
    /// use thermite::{Dependency, Depends, Error, Resolves, get};
    ///
    /// #[derive(Clone)]
    /// struct Now(u128);
    ///
    /// impl Dependency for Now {
    ///     type Needs = ();
    ///     type Rejection = Error;
    ///     const RESOLVES: Resolves = Resolves::EachUse;
    ///
    ///     async fn resolve((): ()) -> Result<Self, Error> {
    ///         let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    ///         Ok(Self(since.as_nanos()))
    ///     }
    /// }
    ///
    /// #[get("/timing")]
    /// async fn timing(Depends(Now(first)): Depends<Now>, Depends(Now(second)): Depends<Now>) -> String {
    ///     format!("{first} then {second}")
    /// }
    /// ```
    const RESOLVES: Resolves = Resolves::OncePerRequest;

    /// Works out the value from what it needs, or fails with the response to answer.
    fn resolve(needs: Self::Needs) -> impl Future<Output = Result<Self, Self::Rejection>> + Send;

    /// Cleans up after the handler, like the code after `yield` in a FastAPI dependency.
    ///
    /// It runs only when [`CLOSES`](Dependency::CLOSES) isn't [`Closes::Never`], once per
    /// request, with the value [`resolve`](Dependency::resolve) made, the one the handler's
    /// copies were cloned from. The dependencies resolved last close first.
    ///
    /// After a failure (an extractor after this one rejecting, the handler answering an
    /// error or panicking, or a dependency closing before this one failing) it runs before
    /// the response is sent, with [`Outcome::Failed`]. After a success it runs when
    /// [`CLOSES`](Dependency::CLOSES) says, with [`Outcome::Succeeded`]. The dependencies of
    /// a WebSocket close once its handler returns, failed when it returns a disconnect.
    ///
    /// When the request ends without getting there, such as when the client goes away, a
    /// streamed body fails, a background task or a `close` before it panics, it still runs,
    /// failed, on a task of its own. It runs only for a `Depends` taken through a route, so an
    /// extractor of your own that takes one inside must forward
    /// [`require`](FromRequest::require) to it.
    ///
    /// It does nothing by default.
    ///
    /// # Errors
    ///
    /// A rejection answers in place of the handler's response, and the dependencies closing
    /// after this one see a failure. Once the response is sent, it is logged instead.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use thermite::{Closes, Dependency, Depends, Error, Outcome, get};
    /// use tokio::sync::Mutex;
    ///
    /// #[derive(Clone, Default)]
    /// struct Transaction(Arc<Mutex<Vec<String>>>);
    ///
    /// impl Dependency for Transaction {
    ///     type Needs = ();
    ///     type Rejection = Error;
    ///     const CLOSES: Closes = Closes::BeforeResponse;
    ///
    ///     async fn resolve((): ()) -> Result<Self, Error> {
    ///         Ok(Self::default())
    ///     }
    ///
    ///     async fn close(self, outcome: Outcome) -> Result<(), Error> {
    ///         let changes = self.0.lock().await;
    ///         match outcome {
    ///             Outcome::Succeeded => tracing::info!(changes = changes.len(), "committed"),
    ///             _ => tracing::info!("rolled back"),
    ///         }
    ///         Ok(())
    ///     }
    /// }
    ///
    /// #[get("/items")]
    /// async fn create_item(Depends(transaction): Depends<Transaction>) -> &'static str {
    ///     transaction.0.lock().await.push("insert item".to_owned());
    ///     "created"
    /// }
    /// ```
    fn close(self, outcome: Outcome) -> impl Future<Output = Result<(), Self::Rejection>> + Send {
        async move {
            let _ = outcome;
            Ok(())
        }
    }
}

/// How the request went, for a [`Dependency`] closing after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Outcome {
    /// The handler answered without an error, and the dependencies closed before this one succeeded.
    Succeeded,
    /// An extractor rejected, the handler answered an error or panicked, or a dependency failed to close.
    Failed,
}

/// Whether a [`Dependency`] closes, and when after a handler that succeeded, like the `scope` of FastAPI's `Depends`.
///
/// After a failure, a dependency that closes does so before the error response is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Closes {
    /// It has no [`close`](Dependency::close), like a FastAPI dependency that returns rather than yields.
    #[default]
    Never,
    /// Once the response and its background tasks are sent, so a streamed body can still use the value; FastAPI's `scope="request"`.
    AfterResponse,
    /// Before the response is sent, so a failure to close, such as a failed commit, answers in its place; FastAPI's `scope="function"`.
    BeforeResponse,
}

/// Whether a [`Dependency`] runs once per request or again for each use, like the `use_cache` of FastAPI's `Depends`.
///
/// Unlike `use_cache`, it belongs to the dependency rather than to each place that takes it, so
/// every [`Depends`] of one dependency resolves the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Resolves {
    /// Once per request, its value shared by everything that takes it; FastAPI's `use_cache=True`.
    #[default]
    OncePerRequest,
    /// Again for each [`Depends`] that takes it; FastAPI's `use_cache=False`.
    EachUse,
}

/// The extractor of a [`Dependency`], like FastAPI's `Depends`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Depends<T>(pub T);

impl<T: Dependency> FromRequest for Depends<T> {
    type Rejection = Response;

    fn describe(description: RouteDescription) -> RouteDescription {
        description.dependency(describe_dependency::<T>)
    }

    fn require(requirements: &mut Requirements) {
        requirements.cache_dependencies();
        let enclosing = requirements.enter_dependency::<T>(T::CLOSES);
        T::Needs::require(requirements);
        requirements.leave_dependency(enclosing);
    }

    async fn from_request(request: &Request, arguments: &Arguments) -> Result<Self, Response> {
        let cache = request.extensions().get::<DependencyCache>();
        if T::RESOLVES == Resolves::EachUse {
            let value = resolve::<T>(request, arguments).await?;
            if let Some(cache) = cache
                && T::CLOSES != Closes::Never
            {
                let slot = Arc::new(tokio::sync::Mutex::new(Some(value.clone())));
                cache.resolved().closes.push(Close::new::<T>(slot));
            }
            return Ok(Self(value));
        }
        let slot = cache.and_then(DependencyCache::slot::<T>);
        // an extractor needing the same dependency meanwhile waits here, then takes the value
        let mut cached = match &slot {
            Some(slot) => Some(slot.lock().await),
            None => None,
        };
        if let Some(value) = cached.as_deref().and_then(Option::as_ref) {
            return Ok(Self(value.clone()));
        }
        let value = resolve::<T>(request, arguments).await?;
        if let (Some(cached), Some(slot), Some(cache)) = (cached.as_mut(), &slot, cache) {
            **cached = Some(value.clone());
            if T::CLOSES != Closes::Never {
                cache
                    .resolved()
                    .closes
                    .push(Close::new::<T>(Arc::clone(slot)));
            }
        }
        Ok(Self(value))
    }
}

// through its override when the app has one
#[allow(clippy::result_large_err)] // the Result `Depends::from_request` returns, passed on at once
async fn resolve<T: Dependency>(request: &Request, arguments: &Arguments) -> Result<T, Response> {
    if let Some(overriding) = DependencyOverrides::resolve::<T>(request) {
        return overriding.await;
    }
    let needs = T::Needs::from_request(request, arguments)
        .await
        .map_err(IntoResponse::into_response)?;
    T::resolve(needs).await.map_err(IntoResponse::into_response)
}

fn describe_dependency<T: Dependency>(dependency: RouteDescription) -> RouteDescription {
    describe_failures::<T::Rejection>(describe_extractor::<T::Needs>(dependency))
}

type Slot<T> = Arc<tokio::sync::Mutex<Option<T>>>;

// a route using Depends puts one in each request, so a dependency runs once however many extractors need it
#[derive(Clone, Default)]
pub(crate) struct DependencyCache(Arc<Mutex<Resolved>>);

#[derive(Default)]
struct Resolved {
    slots: HashMap<TypeId, Box<dyn Any + Send>>,
    // in the order resolved, so they close the other way round
    closes: Vec<Close>,
}

// what is still here when the request is dropped, such as when the client went away, closes failed
impl Drop for Resolved {
    fn drop(&mut self) {
        drop(Pending::in_closing_order(mem::take(&mut self.closes)));
    }
}

impl DependencyCache {
    // the lock is released before anyone awaits a slot or a close, so a std Mutex is enough for it
    fn resolved(&self) -> MutexGuard<'_, Resolved> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_closes(&self) -> Pending {
        Pending::in_closing_order(mem::take(&mut self.resolved().closes))
    }

    fn slot<T: Send + 'static>(&self) -> Option<Slot<T>> {
        self.resolved()
            .slots
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(Slot::<T>::default()))
            .downcast_ref::<Slot<T>>()
            .cloned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::convert::Infallible;
    use std::future::ready;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use http::Method;
    use thermite_core::{Parameter, Schema};

    use super::*;

    struct Limit;

    impl FromRequest for Limit {
        type Rejection = Infallible;

        fn describe(description: RouteDescription) -> RouteDescription {
            description.parameter(Parameter::query("limit", Schema::integer()))
        }

        fn from_request(
            _: &Request,
            _: &Arguments,
        ) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    #[derive(Clone)]
    struct Paging;

    impl Dependency for Paging {
        type Needs = Limit;
        type Rejection = Infallible;

        fn resolve(_: Limit) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    #[derive(Clone)]
    struct Listing;

    impl Dependency for Listing {
        type Needs = (Depends<Paging>, Depends<Paging>);
        type Rejection = Infallible;

        fn resolve(_: Self::Needs) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    #[tokio::test]
    async fn declares_each_dependency_as_a_group_of_its_own() {
        let paging = |description: RouteDescription| {
            description
                .dependency(|paging| paging.parameter(Parameter::query("limit", Schema::integer())))
        };
        let description =
            Depends::<Listing>::describe(RouteDescription::new(Method::GET, "/items"));
        let resolved =
            Depends::<Listing>::from_request(&Request::default(), &Arguments::default()).await;

        assert_eq!(
            description,
            RouteDescription::new(Method::GET, "/items")
                .dependency(|listing| paging(paging(listing)))
        );
        assert!(resolved.is_ok());
    }

    static UNCACHED_RUNS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone)]
    struct Uncached;

    impl Dependency for Uncached {
        type Needs = ();
        type Rejection = Infallible;

        fn resolve((): ()) -> impl Future<Output = Result<Self, Infallible>> + Send {
            UNCACHED_RUNS.fetch_add(1, Ordering::SeqCst);
            ready(Ok(Self))
        }
    }

    #[tokio::test]
    async fn resolves_every_time_outside_a_handler() {
        let request = Request::default();
        let arguments = Arguments::default();

        Depends::<Uncached>::from_request(&request, &arguments)
            .await
            .unwrap();
        Depends::<Uncached>::from_request(&request, &arguments)
            .await
            .unwrap();

        assert_eq!(UNCACHED_RUNS.load(Ordering::SeqCst), 2);
    }

    #[derive(Clone)]
    struct Fresh;

    impl Dependency for Fresh {
        type Needs = ();
        type Rejection = Infallible;
        const CLOSES: Closes = Closes::BeforeResponse;
        const RESOLVES: Resolves = Resolves::EachUse;

        fn resolve((): ()) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    #[tokio::test]
    async fn resolves_a_dependency_for_each_use_without_a_cache_to_close_it_from() {
        let resolved =
            Depends::<Fresh>::from_request(&Request::default(), &Arguments::default()).await;

        assert!(resolved.is_ok());
    }

    static FAILED_CLOSES: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone)]
    struct Abandoned;

    impl Dependency for Abandoned {
        type Needs = ();
        type Rejection = Infallible;
        const CLOSES: Closes = Closes::AfterResponse;

        fn resolve((): ()) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }

        fn close(self, outcome: Outcome) -> impl Future<Output = Result<(), Infallible>> + Send {
            if outcome == Outcome::Failed {
                FAILED_CLOSES.fetch_add(1, Ordering::SeqCst);
            }
            ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn closes_failed_on_a_task_of_its_own_when_the_request_is_dropped_first() {
        let mut request = Request::default();
        request.extensions_mut().insert(DependencyCache::default());

        Depends::<Abandoned>::from_request(&request, &Arguments::default())
            .await
            .unwrap();
        drop(request);
        for _ in 0..100 {
            if FAILED_CLOSES.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::task::yield_now().await;
        }

        assert_eq!(FAILED_CLOSES.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn closes_without_doing_anything_by_default() {
        let closed = Paging::close(Paging, Outcome::Failed).await;

        assert!(closed.is_ok());
    }
}
