use std::convert::Infallible;
use std::future::{Future, ready};
use std::sync::Arc;

use thermite_core::{Arguments, Request};

use crate::extract::FromRequest;
use crate::requirements::Requirements;

/// The OAuth2 scopes the route requires, like FastAPI's `SecurityScopes`, for a dependency to check the token against.
///
/// A route requires scopes with `scopes(...)` in its attribute, or with
/// [`Handler::scopes`](crate::Handler::scopes) and [`Router::scopes`](crate::Router::scopes);
/// the router's come first. A route that requires none gives an empty list.
///
/// ```
/// use thermite::{Dependency, HttpError, SecurityScheme, SecurityScopes, StatusCode, get};
///
/// #[derive(SecurityScheme)]
/// #[security(oauth2_password, token_url = "token", scopes("items" = "Read items."))]
/// struct Token(String);
///
/// #[derive(Clone)]
/// struct CurrentUser(String);
///
/// impl Dependency for CurrentUser {
///     type Needs = (SecurityScopes, Token);
///     type Rejection = HttpError;
///
///     async fn resolve((scopes, Token(token)): (SecurityScopes, Token)) -> Result<Self, HttpError> {
///         // a real app reads the scopes granted to the token from the token itself
///         let granted = ["items"];
///         match scopes.scopes().iter().find(|scope| !granted.contains(&scope.as_str())) {
///             Some(_) => Err(HttpError::new(StatusCode::UNAUTHORIZED, "Not enough permissions")),
///             None => Ok(Self(token)),
///         }
///     }
/// }
///
/// #[get("/users/me/items", scopes("items"))]
/// async fn read_own_items(_: thermite::Depends<CurrentUser>) -> &'static str {
///     "your items"
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityScopes(Arc<[String]>);

impl SecurityScopes {
    pub(crate) fn new(scopes: &[String]) -> Self {
        Self(scopes.into())
    }

    /// The scopes in order, those of the route's routers first.
    #[must_use]
    pub fn scopes(&self) -> &[String] {
        &self.0
    }

    /// The scopes separated by spaces, FastAPI's `scope_str`, as a `WWW-Authenticate` challenge names them in `scope="..."`.
    #[must_use]
    pub fn scope_string(&self) -> String {
        self.0.join(" ")
    }
}

impl FromRequest for SecurityScopes {
    type Rejection = Infallible;

    fn require(requirements: &mut Requirements) {
        requirements.read_security_scopes();
    }

    fn from_request(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        let scopes = request.extensions().get::<Self>().cloned();
        ready(Ok(scopes.unwrap_or_default()))
    }
}
