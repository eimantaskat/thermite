use std::error::Error;
use std::future::{Future, ready};

use crate::state::FromState;

/// Something an app starts before its first request and stops after its last, such as a database pool.
///
/// It is started before the app serves and stopped on shutdown. Once started, it is state: handlers take it as
/// [`State<T>`](crate::State). An app adds it with [`App::resource`](crate::App::resource).
///
/// ```
/// use std::convert::Infallible;
///
/// use thermite::{App, Resource, RouteError, State, get, routes};
///
/// struct Settings {
///     greeting: String,
/// }
///
/// struct Greeter {
///     greeting: String,
/// }
///
/// impl Resource for Greeter {
///     type Needs = State<Settings>;
///     type Error = Infallible;
///
///     async fn start(State(settings): State<Settings>) -> Result<Self, Infallible> {
///         Ok(Self {
///             greeting: settings.greeting.clone(),
///         })
///     }
/// }
///
/// #[get("/")]
/// async fn greet(State(greeter): State<Greeter>) -> String {
///     greeter.greeting.clone()
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new()
///         .state(Settings { greeting: "Hello".to_owned() })
///         .resource::<Greeter>()
///         .routes(routes![greet])
/// }
/// # assert!(app().is_ok());
/// ```
pub trait Resource: Send + Sync + Sized + 'static {
    /// What it needs to start: a [`State<T>`](crate::State), a tuple of them, or `()` for nothing.
    type Needs: FromState;
    /// What starting may fail with, which stops the app from starting.
    type Error: Error + Send + Sync + 'static;

    /// Starts the resource, given what it needs.
    fn start(needs: Self::Needs) -> impl Future<Output = Result<Self, Self::Error>> + Send;

    /// Stops the resource once the server has closed every connection; by default it does nothing.
    fn stop(&self) -> impl Future<Output = ()> + Send {
        ready(())
    }
}
