use std::any::{TypeId, type_name};
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use thermite_core::{ParameterLocation, Request, RouteUrls};
use tokio::sync::OnceCell;

use crate::dependency::{Dependency, DependencyOverrides};
use crate::requirements::{Requirements, StateType};
use crate::resource::Resource;
use crate::state::{FromState, StateMap};

/// Why an app could not start, which the server reports as [`ServerError::Startup`](crate::ServerError::Startup).
///
/// Every state a route or resource takes is checked before any resource starts, so these
/// mistakes are found before anything has to be undone.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartupError {
    /// A route or resource takes a [`State<T>`](crate::State) that nothing adds.
    #[error("{needed_by} needs the state {state}, but no .state() or .resource() adds it")]
    MissingState {
        /// The state's type.
        state: &'static str,
        /// The route or resource that takes it.
        needed_by: String,
    },
    /// A dependency closing after the response needs one closing before it, which it would use after it closed.
    #[error(
        "{needed_by} takes the dependency {dependency}, which closes after the response, but needs {needs}, which closes before it"
    )]
    DependencyScope {
        /// The dependency with [`Closes::AfterResponse`](crate::Closes::AfterResponse).
        dependency: &'static str,
        /// The dependency with [`Closes::BeforeResponse`](crate::Closes::BeforeResponse) it needs.
        needs: &'static str,
        /// The route that takes it.
        needed_by: String,
    },
    /// A model that forbids unknown fields, read from headers or cookies, which always ignore them.
    ///
    /// Requests carry headers and cookies the app never declares, from browsers, proxies and
    /// other sites' scripts, so refusing them would refuse ordinary requests; rather than ignore
    /// the model's setting, the app does not start. Such a model takes
    /// `#[model(unknown_fields = "ignore")]`.
    #[error(
        "{needed_by} reads {model} from the {location} parameters, which always ignore unknown fields, but the model forbids them; give it #[model(unknown_fields = \"ignore\")]"
    )]
    UnknownFieldsInHeadersOrCookies {
        /// The model's type.
        model: &'static str,
        /// Where it is read from.
        location: ParameterLocation,
        /// The route that reads it.
        needed_by: String,
    },
    /// A parameter model declaring a field that its `Deserialize` doesn't read, so the parameter would be declared but never read.
    ///
    /// `#[derive(Model)]` always agrees with serde; a model written by hand lists in
    /// [`Model::fields`](crate::Model::fields) the names its `Deserialize` reads.
    #[error(
        "{needed_by} reads {model} from the {location} parameters, which declares the field {field} that its Deserialize doesn't read"
    )]
    UnreadParameterField {
        /// The model's type.
        model: &'static str,
        /// Where it is read from.
        location: ParameterLocation,
        /// The field its `Deserialize` doesn't read.
        field: String,
        /// The route that reads it.
        needed_by: String,
    },
    /// A dependency added to the app with [`App::dependency`](crate::App::dependency) after a route, which doesn't run it.
    #[error(
        "the app dependency {dependency} is added after {route}, which doesn't run it; add app dependencies before the routes"
    )]
    DependencyAfterRoutes {
        /// The dependency's type.
        dependency: &'static str,
        /// The first route added before it.
        route: String,
    },
    /// A route requiring OAuth2 scopes that nothing it runs reads with [`SecurityScopes`](crate::SecurityScopes), so nothing checks them.
    ///
    /// In FastAPI the scopes go on the `Security(...)` dependency that checks them; here they
    /// go on the route, so the app refuses to start rather than document scopes it doesn't
    /// require.
    #[error(
        "{route} requires the scopes {scopes:?}, but nothing it runs takes SecurityScopes to check them"
    )]
    UncheckedScopes {
        /// The route.
        route: String,
        /// The scopes it requires.
        scopes: Vec<String>,
    },
    /// A resource added twice, or added both as a resource and as state.
    #[error("the resource {resource} is added more than once, as a resource or as state")]
    DuplicateResource {
        /// The resource's type.
        resource: &'static str,
    },
    /// A resource whose `Needs` include itself.
    #[error("the resource {resource} needs itself")]
    NeedsItself {
        /// The resource's type.
        resource: &'static str,
    },
    /// A resource that needs another one added after it, which has not started yet.
    #[error("the resource {resource} needs {needs}, which is added after it")]
    ResourceOrder {
        /// The resource's type.
        resource: &'static str,
        /// The type it needs.
        needs: &'static str,
    },
    /// A resource's [`start`](crate::Resource::start) failed; those started before it are stopped.
    #[error("the resource {resource} failed to start")]
    Resource {
        /// The resource's type.
        resource: &'static str,
        /// The error it failed with.
        source: Box<dyn Error + Send + Sync>,
    },
}

type BoxedFuture<'a, Output> = Pin<Box<dyn Future<Output = Output> + Send + 'a>>;

// the state and resources of an app, started before its first request and stopped after its last
#[derive(Default)]
pub(crate) struct Lifespan {
    states: StateMap,
    // shared with each request, never copied, since nothing changes them once the app starts
    overrides: Arc<DependencyOverrides>,
    resources: Vec<Box<dyn Start>>,
    requirements: Vec<(String, Requirements)>,
    // reported at startup rather than serve the routes before it unguarded
    dependency_after_routes: Option<(&'static str, String)>,
    // the first route whose scopes nothing checks, with them
    unchecked_scopes: Option<(String, Vec<String>)>,
    running: OnceCell<Running>,
    route_urls: Arc<OnceLock<RouteUrls>>,
}

struct Running {
    states: Arc<StateMap>,
    resources: Vec<Arc<dyn Stop>>,
}

impl Lifespan {
    pub(crate) fn add_state<T: Send + Sync + 'static>(&mut self, value: T) {
        self.states.insert(Arc::new(value));
    }

    pub(crate) fn override_dependency<T, Resolve, Resolved>(&mut self, resolve: Resolve)
    where
        T: Dependency,
        Resolve: Fn() -> Resolved + Send + Sync + 'static,
        Resolved: Future<Output = Result<T, T::Rejection>> + Send + 'static,
    {
        Arc::make_mut(&mut self.overrides).insert::<T, _, _>(resolve);
    }

    pub(crate) fn add_resource<T: Resource>(&mut self) {
        self.resources.push(Box::new(Starter::<T>(PhantomData)));
    }

    // the app keeps the dependency; this only notes when routes added before it won't run it
    pub(crate) fn note_app_dependency(&mut self, dependency: &'static str) {
        if self.dependency_after_routes.is_none()
            && let Some((route, _)) = self.requirements.first()
        {
            self.dependency_after_routes = Some((dependency, route.clone()));
        }
    }

    pub(crate) fn note_unchecked_scopes(&mut self, route: &str, scopes: &[String]) {
        if self.unchecked_scopes.is_none() {
            self.unchecked_scopes = Some((route.to_owned(), scopes.to_vec()));
        }
    }

    pub(crate) fn require(&mut self, needed_by: String, requirements: Requirements) {
        self.requirements.push((needed_by, requirements));
    }

    // shared with the routes before it is built, since they are added before the app starts
    pub(crate) fn route_urls(&self) -> &Arc<OnceLock<RouteUrls>> {
        &self.route_urls
    }

    pub(crate) fn build_route_urls(&self, build: impl FnOnce() -> RouteUrls) {
        self.route_urls.get_or_init(build);
    }

    pub(crate) async fn startup(&self) -> Result<(), StartupError> {
        self.running.get_or_try_init(|| self.start()).await?;
        Ok(())
    }

    pub(crate) async fn shutdown(&self) {
        if let Some(running) = self.running.get() {
            stop_in_reverse(&running.resources).await;
        }
    }

    // none of either when the app has none, so a request then costs nothing more
    pub(crate) fn hand_state_and_overrides_to(&self, request: &mut Request) {
        let Some(running) = self.running.get() else {
            return;
        };
        if !running.states.is_empty() {
            request.extensions_mut().insert(Arc::clone(&running.states));
        }
        if !self.overrides.is_empty() {
            request.extensions_mut().insert(Arc::clone(&self.overrides));
        }
    }

    async fn start(&self) -> Result<Running, StartupError> {
        self.check()?;
        let mut states = self.states.clone();
        let mut started = Vec::with_capacity(self.resources.len());
        for resource in &self.resources {
            match resource.start(&mut states).await {
                Ok(resource) => started.push(resource),
                Err(error) => {
                    stop_in_reverse(&started).await;
                    return Err(error);
                }
            }
        }
        Ok(Running {
            states: Arc::new(states),
            resources: started,
        })
    }

    // before any resource starts, so a mistake found here has no side effects to undo
    fn check(&self) -> Result<(), StartupError> {
        if let Some((dependency, route)) = &self.dependency_after_routes {
            return Err(StartupError::DependencyAfterRoutes {
                dependency,
                route: route.clone(),
            });
        }
        if let Some((route, scopes)) = &self.unchecked_scopes {
            return Err(StartupError::UncheckedScopes {
                route: route.clone(),
                scopes: scopes.clone(),
            });
        }
        let added = |id| self.states.contains(id) || self.resource_starting(id).is_some();
        for (position, resource) in self.resources.iter().enumerate() {
            // a second start would replace the first value, while both get stopped
            if self.states.contains(resource.id())
                || self.resource_starting(resource.id()) != Some(position)
            {
                return Err(StartupError::DuplicateResource {
                    resource: resource.name(),
                });
            }
            let mut requirements = Requirements::default();
            resource.require(&mut requirements);
            let started_before = |id| {
                self.states.contains(id)
                    || self
                        .resource_starting(id)
                        .is_some_and(|other| other < position)
            };
            if let Some(state) = requirements.first_missing_state(started_before, |_| false) {
                return Err(if state.id == resource.id() {
                    StartupError::NeedsItself {
                        resource: resource.name(),
                    }
                } else if added(state.id) {
                    StartupError::ResourceOrder {
                        resource: resource.name(),
                        needs: state.name,
                    }
                } else {
                    missing(state, format!("the resource {}", resource.name()))
                });
            }
        }
        let overridden = |id| self.overrides.contains(id);
        for (needed_by, requirements) in &self.requirements {
            if let Some(state) = requirements.first_missing_state(added, overridden) {
                return Err(missing(state, needed_by.clone()));
            }
            if let Some(conflict) = requirements.scope_conflict(overridden) {
                return Err(StartupError::DependencyScope {
                    dependency: conflict.dependency,
                    needs: conflict.needs,
                    needed_by: needed_by.clone(),
                });
            }
            if let Some(unread) = requirements.unread_parameter_field() {
                return Err(StartupError::UnreadParameterField {
                    model: unread.model,
                    location: unread.location,
                    field: unread.field.clone(),
                    needed_by: needed_by.clone(),
                });
            }
            if let Some(parameters) = requirements.header_or_cookie_model_forbidding_unknown() {
                return Err(StartupError::UnknownFieldsInHeadersOrCookies {
                    model: parameters.model,
                    location: parameters.location,
                    needed_by: needed_by.clone(),
                });
            }
        }
        Ok(())
    }

    // the position of the resource of this type, which is also its state
    fn resource_starting(&self, id: TypeId) -> Option<usize> {
        self.resources
            .iter()
            .position(|resource| resource.id() == id)
    }
}

impl fmt::Debug for Lifespan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Lifespan")
            .field("states", &self.states)
            .field("overrides", &self.overrides)
            .field(
                "resources",
                &self
                    .resources
                    .iter()
                    .map(|resource| resource.name())
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

fn missing(state: StateType, needed_by: String) -> StartupError {
    StartupError::MissingState {
        state: state.name,
        needed_by,
    }
}

async fn stop_in_reverse(resources: &[Arc<dyn Stop>]) {
    for resource in resources.iter().rev() {
        resource.stop_boxed().await;
    }
}

// Resource is generic over its own type, so a list of them goes through these two traits
trait Start: Send + Sync {
    fn id(&self) -> TypeId;

    fn name(&self) -> &'static str;

    fn require(&self, requirements: &mut Requirements);

    fn start<'a>(
        &self,
        states: &'a mut StateMap,
    ) -> BoxedFuture<'a, Result<Arc<dyn Stop>, StartupError>>;
}

trait Stop: Send + Sync {
    fn stop_boxed(&self) -> BoxedFuture<'_, ()>;
}

struct Starter<T>(PhantomData<fn() -> T>);

impl<T: Resource> Start for Starter<T> {
    fn id(&self) -> TypeId {
        TypeId::of::<T>()
    }

    fn name(&self) -> &'static str {
        type_name::<T>()
    }

    fn require(&self, requirements: &mut Requirements) {
        T::Needs::require(requirements);
    }

    fn start<'a>(
        &self,
        states: &'a mut StateMap,
    ) -> BoxedFuture<'a, Result<Arc<dyn Stop>, StartupError>> {
        Box::pin(async move {
            let needs =
                T::Needs::from_state(states).map_err(|state| StartupError::MissingState {
                    state,
                    needed_by: format!("the resource {}", type_name::<T>()),
                })?;
            let resource = T::start(needs)
                .await
                .map_err(|source| StartupError::Resource {
                    resource: type_name::<T>(),
                    source: Box::new(source),
                })?;
            let resource = Arc::new(resource);
            states.insert(Arc::clone(&resource));
            Ok(resource as Arc<dyn Stop>)
        })
    }
}

impl<T: Resource> Stop for T {
    fn stop_boxed(&self) -> BoxedFuture<'_, ()> {
        Box::pin(self.stop())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::convert::Infallible;
    use std::future::ready;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::state::State;

    use super::*;

    struct Settings;

    static POOL_STARTS: AtomicUsize = AtomicUsize::new(0);

    struct Pool;

    impl Resource for Pool {
        type Needs = State<Settings>;
        type Error = Infallible;

        fn start(_: State<Settings>) -> impl Future<Output = Result<Self, Infallible>> + Send {
            POOL_STARTS.fetch_add(1, Ordering::SeqCst);
            ready(Ok(Self))
        }
    }

    fn lifespan() -> Lifespan {
        let mut lifespan = Lifespan::default();
        lifespan.add_state(Settings);
        lifespan.add_resource::<Pool>();
        lifespan
    }

    #[tokio::test]
    async fn starts_its_resources_once_however_often_startup_runs() {
        let lifespan = lifespan();

        lifespan.startup().await.unwrap();
        lifespan.startup().await.unwrap();
        lifespan.shutdown().await;

        assert_eq!(POOL_STARTS.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn hands_no_map_to_requests_when_the_app_has_no_state_or_overrides() {
        let lifespan = Lifespan::default();
        let mut request = Request::default();

        lifespan.startup().await.unwrap();
        lifespan.hand_state_and_overrides_to(&mut request);
        lifespan.shutdown().await;

        assert!(request.extensions().get::<Arc<StateMap>>().is_none());
        assert!(
            request
                .extensions()
                .get::<Arc<DependencyOverrides>>()
                .is_none()
        );
    }

    #[tokio::test]
    async fn hands_no_state_to_requests_before_startup() {
        let lifespan = lifespan();
        let mut request = Request::default();

        lifespan.hand_state_and_overrides_to(&mut request);
        lifespan.shutdown().await;

        assert!(request.extensions().get::<Arc<StateMap>>().is_none());
    }

    #[tokio::test]
    async fn a_resource_started_without_its_needs_reports_them_missing() {
        let mut states = StateMap::default();

        let started = Starter::<Pool>(PhantomData).start(&mut states).await;

        assert!(matches!(
            started.err(),
            Some(StartupError::MissingState { state, .. }) if state == type_name::<Settings>()
        ));
    }

    #[derive(Clone)]
    struct Token;

    impl Dependency for Token {
        type Needs = ();
        type Rejection = Infallible;

        fn resolve((): ()) -> impl Future<Output = Result<Self, Infallible>> + Send {
            ready(Ok(Self))
        }
    }

    #[test]
    fn debug_output_lists_the_states_overrides_and_resources() {
        let mut lifespan = lifespan();
        lifespan.override_dependency(|| ready(Ok(Token)));

        assert_eq!(
            format!("{lifespan:?}"),
            format!(
                "Lifespan {{ states: {{{:?}}}, overrides: {{{:?}}}, resources: [{:?}], .. }}",
                type_name::<Settings>(),
                type_name::<Token>(),
                type_name::<Pool>()
            )
        );
    }
}
