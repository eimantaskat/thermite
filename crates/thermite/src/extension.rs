use std::any::type_name;
use std::convert::Infallible;
use std::future::{Future, ready};

use thermite_core::{Arguments, Request, Response, RouteDescription};

use crate::extract::{FromRequest, OptionalFromRequest};
use crate::response::internal_server_error;

/// The extractor of a value a middleware put in the request's extensions, like reading FastAPI's `request.state`.
///
/// The handler gets a clone of it. A request without one answers 500 `Internal Server Error`, as
/// FastAPI does when `request.state` lacks the attribute, and logs which type was missing; taken
/// as `Option<Extension<T>>`, it is `None` instead. The example tests it with a `TestClient`,
/// from the `test-client` feature.
///
/// ```
/// use thermite::{App, Extension, Next, Request, TestClient, get, routes};
///
/// #[derive(Clone)]
/// struct User(String);
///
/// #[get("/me")]
/// async fn read_me(Extension(User(name)): Extension<User>) -> String {
///     name
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let app = App::new()
///     .middleware(|mut request: Request, next: Next| async move {
///         request.extensions_mut().insert(User("alice".to_owned()));
///         next.run(request).await
///     })
///     .routes(routes![read_me])?;
/// let client = TestClient::start(app).await?;
/// assert_eq!(client.get("/me").send().await?.text()?, "alice");
/// client.stop().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Extension<T>(pub T);

impl<T: Clone + Send + Sync + 'static> FromRequest for Extension<T> {
    type Rejection = Response;

    fn from_request(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        let extension = request.extensions().get::<T>().cloned().map(Self);
        ready(extension.ok_or_else(|| {
            tracing::error!(extension = type_name::<T>(), "extension is missing");
            internal_server_error()
        }))
    }
}

impl<T: Clone + Send + Sync + 'static> OptionalFromRequest for Extension<T> {
    type Rejection = Infallible;

    fn describe_optional(description: RouteDescription) -> RouteDescription {
        description
    }

    fn from_request_optional(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Option<Self>, Infallible>> + Send {
        ready(Ok(request.extensions().get::<T>().cloned().map(Self)))
    }
}
