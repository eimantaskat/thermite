mod redirect;
mod refused;
mod set_cookie;

use std::error::Error;
use std::sync::Arc;

use bytes::Bytes;
use http::header::{CONTENT_TYPE, IF_NONE_MATCH};
use http::{HeaderMap, HeaderValue, StatusCode};

use crate::body::Body;
use crate::handler::Response;
use crate::parse::decode_latin1;
pub use redirect::{NotLocal, Redirect};
pub(crate) use refused::{body_refused, service_unavailable};
pub use set_cookie::{InvalidCookie, SameSite, SetCookie};

// 9999-12-31T23:59:59Z, the last moment an HTTP date can be written for
pub(crate) const LATEST_HTTP_DATE: u64 = 253_402_300_799;

pub(crate) fn json_response(status: StatusCode, body: impl Into<Bytes>) -> Response {
    let mut response = Response::new(Body::from(body.into()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

// not a 1xx, a 204 or a 304, which HTTP sends without a body
pub(crate) fn allows_body(status: StatusCode) -> bool {
    !(status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED)
}

// whether the client holds `etag` by its If-None-Match, or `None` without one; a weak tag matches too
pub(crate) fn matches_if_none_match(headers: &HeaderMap, etag: &str) -> Option<bool> {
    let tags = headers
        .get(IF_NONE_MATCH)
        .map(|tags| decode_latin1(tags.as_bytes()))
        .filter(|tags| !tags.is_empty())?;
    Some(
        tags.trim() == "*"
            || tags.split(',').any(|tag| {
                let tag = tag.trim();
                tag.strip_prefix("W/").unwrap_or(tag) == etag
            }),
    )
}

pub(crate) fn internal_server_error() -> Response {
    plain_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

pub(crate) fn plain_text(status: StatusCode, text: impl Into<Body>) -> Response {
    let mut response = Response::new(text.into());
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

// the error a response answers, kept so that an exception handler can replace the response
#[derive(Clone)]
struct AttachedError(Arc<dyn Error + Send + Sync>);

/// Attaches the error `response` answers, so an exception handler can find it and replace the response.
pub fn attach_error(response: &mut Response, error: Arc<dyn Error + Send + Sync>) {
    response.extensions_mut().insert(AttachedError(error));
}

/// The error attached to `response` by [`attach_error`], if any.
#[must_use]
pub fn response_error(response: &Response) -> Option<&(dyn Error + Send + Sync + 'static)> {
    response
        .extensions()
        .get::<AttachedError>()
        .map(|attached| attached.0.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_1xx_204_or_304_is_sent_without_a_body() {
        let without: Vec<_> = (100..600)
            .filter_map(|code| StatusCode::from_u16(code).ok())
            .filter(|status| !allows_body(*status))
            .map(|status| status.as_u16())
            .collect();

        assert_eq!(
            without,
            [(100..200).collect::<Vec<_>>(), vec![204, 304]].concat()
        );
    }

    #[test]
    fn a_response_answers_no_error_until_one_is_attached() {
        let mut response = json_response(StatusCode::BAD_GATEWAY, "{}");
        let before = response_error(&response).is_none();

        attach_error(&mut response, Arc::new(std::fmt::Error));

        assert!(before);
        let attached = response_error(&response).and_then(|error| error.downcast_ref());
        assert_eq!(attached, Some(&std::fmt::Error));
    }
}
