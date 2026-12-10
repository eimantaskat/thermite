use http::StatusCode;

use crate::handler::{Request, Response};
use crate::request_body::BodyRefusal;
#[cfg(feature = "multipart")]
use crate::request_body::UnreadBody;
use crate::response::body_refused;

/// Why a body a middleware [reads whole](read_whole_body) was refused: past its limit, slower than its read timeout, or unreadable.
///
/// Its [response](Self::into_response) is the one the router would have answered the request
/// with: 413, 408 closing the connection, or 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct RequestBodyError(BodyRefusal);

impl RequestBodyError {
    /// The status the refusal answers.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        body_refused(self.0).status()
    }

    /// The response the refusal answers, the same as when the router reads the body.
    ///
    /// The response is made here in the middleware, outside the app's exception handlers, so
    /// they don't reshape it; a middleware wanting another body builds it from
    /// [`status`](Self::status).
    #[must_use]
    pub fn into_response(self) -> Response {
        body_refused(self.0)
    }
}

/// Reads the whole body of a request whose body is left to the router to read as it arrives, so a middleware sees it in `request.body()`.
///
/// With the `multipart` feature, the router reads a multipart form for a route with a form
/// body as it arrives, after the middleware has run, so its files can go to disk: until then
/// the request's body is empty. A middleware that needs the form, such as to check a
/// signature over it, calls this first. The body is then held in memory, up to the route's
/// body limit, within the same limit and body read timeout, and the router reads the form from
/// it. Any other request already has its whole body, and is left as it is.
///
/// ```
/// use thermite_core::{Next, Request, Response, read_whole_body};
///
/// async fn log_body_size(mut request: Request, next: Next) -> Response {
///     if let Err(error) = read_whole_body(&mut request).await {
///         return error.into_response();
///     }
///     tracing::info!(bytes = request.body().len(), "body read");
///     next.run(request).await
/// }
/// ```
///
/// # Errors
///
/// Returns a [`RequestBodyError`] when the body is past its limit, slower than its read
/// timeout, or can't be read; the request's body is then left empty.
// without the feature every body is already whole, so there is nothing to wait for
#[cfg_attr(not(feature = "multipart"), allow(clippy::unused_async))]
pub async fn read_whole_body(request: &mut Request) -> Result<(), RequestBodyError> {
    #[cfg(feature = "multipart")]
    if let Some(chunks) = UnreadBody::take_from(request) {
        *request.body_mut() = chunks.into_bytes().await.map_err(RequestBodyError)?;
    }
    #[cfg(not(feature = "multipart"))]
    let _ = request;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;

    use super::*;

    #[tokio::test]
    async fn leaves_a_body_already_read_whole_as_it_is() {
        let mut request = Request::new(Bytes::from_static(b"whole"));

        read_whole_body(&mut request).await.unwrap();

        assert_eq!(request.body(), "whole");
    }

    #[test]
    fn answers_each_refusal_as_the_router_does() {
        let refusals = [
            (BodyRefusal::TooLarge, StatusCode::PAYLOAD_TOO_LARGE),
            (BodyRefusal::TimedOut, StatusCode::REQUEST_TIMEOUT),
            (BodyRefusal::Unreadable, StatusCode::BAD_REQUEST),
        ];
        for (refusal, status) in refusals {
            let error = RequestBodyError(refusal);

            assert_eq!(error.status(), status);
            assert_eq!(error.into_response().status(), status);
            assert_eq!(error.to_string(), refusal.to_string());
        }
    }
}
