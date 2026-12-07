mod password_form;
mod scopes;

use thermite_core::{
    HttpError, InvalidCredentials, Request, Response, ResponseDescription,
    SecuritySchemeDescription,
};

use crate::response::IntoResponse;

pub use password_form::{OAuth2PasswordRequestForm, OAuth2PasswordRequestFormStrict};
pub use scopes::SecurityScopes;

/// A way a request proves who sent it, like FastAPI's security classes; usually derived with [`#[derive(SecurityScheme)]`](derive@crate::SecurityScheme).
///
/// The derive implements it, with [`FromRequest`](crate::FromRequest) and
/// [`OptionalFromRequest`](crate::OptionalFromRequest), on a newtype
/// holding the credentials. A handler taking the newtype answers 401 without them; one taking
/// `Option` of it gets `None`, like FastAPI's `auto_error=False`, while credentials that are
/// there but invalid still answer 401.
pub trait SecurityScheme: Sized + Send {
    /// The scheme as the docs show it.
    fn scheme() -> SecuritySchemeDescription;

    /// The credentials the request carries for this scheme, or `None` when it carries none.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidCredentials`] for basic credentials that do not decode, or credentials
    /// sent more than once.
    fn authenticate(request: &Request) -> Result<Option<Self>, InvalidCredentials>;

    /// The credentials the request carries for this scheme.
    ///
    /// # Errors
    ///
    /// Returns [`NotAuthenticated`], FastAPI's 401, when there are none or they are invalid.
    fn require(request: &Request) -> Result<Self, NotAuthenticated> {
        match Self::authenticate(request) {
            Ok(Some(credentials)) => Ok(credentials),
            Ok(None) | Err(_) => Err(NotAuthenticated(Self::scheme().not_authenticated())),
        }
    }
}

/// FastAPI's 401 for missing credentials, which unlike FastAPI the docs list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAuthenticated(HttpError);

impl IntoResponse for NotAuthenticated {
    fn describe() -> Vec<ResponseDescription> {
        vec![SecuritySchemeDescription::not_authenticated_response()]
    }

    fn into_response(self) -> Response {
        self.0.into_response()
    }
}
