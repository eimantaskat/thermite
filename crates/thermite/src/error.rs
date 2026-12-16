use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;

use thermite_core::{HttpError, Response, attach_error};

use crate::response::{IntoResponse, internal_server_error};

/// Any error, for a handler that answers every failure with a 500.
///
/// `?` turns any error into it. An [`HttpError`](crate::HttpError) inside keeps its own status
/// and detail, as when the handler returns it directly, and so does a `RateLimited` with the
/// `rate-limit` feature, answered as the `HttpError` it converts into: an exception handler for
/// `HttpError` shapes that answer, and one for `RateLimited` isn't called. An exception handler
/// for any other error's type can replace the 500.
// like anyhow::Error, it does not implement std's Error itself, so that `?` converts any error into it
pub struct Error(Arc<dyn StdError + Send + Sync>);

impl<E: StdError + Send + Sync + 'static> From<E> for Error {
    fn from(error: E) -> Self {
        Self(Arc::new(error))
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, formatter)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

// an HttpError keeps its own status and detail, as when it is returned directly
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Some(error) = self.0.downcast_ref::<HttpError>() {
            return error.clone().into_response();
        }
        #[cfg(feature = "rate-limit")]
        if let Some(refused) = self.0.downcast_ref::<thermite_core::RateLimited>() {
            return HttpError::from(*refused).into_response();
        }
        let mut response = internal_server_error();
        attach_error(&mut response, self.0);
        response
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        HttpError::into_response(self)
    }
}

/// The same answer a limit given to a route gives, as an [`HttpError`], so an exception
/// handler for `HttpError` can shape it.
#[cfg(feature = "rate-limit")]
impl IntoResponse for thermite_core::RateLimited {
    fn into_response(self) -> Response {
        HttpError::from(self).into_response()
    }
}
