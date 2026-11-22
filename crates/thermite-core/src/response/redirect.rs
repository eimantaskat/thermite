use http::header::LOCATION;
use http::{HeaderValue, StatusCode};

use crate::body::Body;
use crate::handler::Response;
use crate::parse::percent_encode;

// what Starlette's RedirectResponse leaves unquoted, so a URL already encoded stays as it is
const SAFE: &str = ":/%#?=@[]!$&'()*+,;";

/// Starlette's `RedirectResponse`: a `307 Temporary Redirect` to a URL, with an empty body.
///
/// ```
/// use thermite_core::Redirect;
///
/// let response = Redirect::to("/items/a b").into_response();
///
/// assert_eq!(response.status(), 307);
/// assert_eq!(response.headers()["location"], "/items/a%20b");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    status: StatusCode,
    location: HeaderValue,
}

impl Redirect {
    /// A redirect to `url`, a path or a whole URL, which is percent-encoded as Starlette does.
    ///
    /// Letters, digits and `_.-~:/%#?=@[]!$&'()*+,;` stay as they are, so an escape already in
    /// the URL is kept; anything else, a space or a non-ASCII letter, becomes `%` and the hex of
    /// its UTF-8 bytes.
    #[must_use]
    pub fn to(url: impl AsRef<str>) -> Self {
        let location = percent_encode(url.as_ref(), SAFE);
        Self {
            status: StatusCode::TEMPORARY_REDIRECT,
            // what percent_encode leaves is visible ASCII, which a header always holds
            location: HeaderValue::from_str(&location)
                .unwrap_or_else(|_| HeaderValue::from_static("/")),
        }
    }

    /// Answers with `status` instead of the 307, such as a `303 See Other` after a form is posted.
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// The `Location` the redirect sends.
    #[must_use]
    pub fn location(&self) -> &HeaderValue {
        &self.location
    }

    /// The response: the status and `Location`, and nothing else.
    #[must_use]
    pub fn into_response(self) -> Response {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = self.status;
        response.headers_mut().insert(LOCATION, self.location);
        response
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn encodes_the_url_as_starlette_does() {
        let redirect = Redirect::to("https://example.com/café x?q=%41&r=a b#frag");

        assert_eq!(
            redirect.location(),
            "https://example.com/caf%C3%A9%20x?q=%41&r=a%20b#frag"
        );
    }

    #[test]
    fn answers_a_307_unless_told_another_status() {
        let temporary = Redirect::to("/a").into_response();
        let see_other = Redirect::to("/a")
            .with_status(StatusCode::SEE_OTHER)
            .into_response();

        assert_eq!(temporary.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(see_other.status(), StatusCode::SEE_OTHER);
        assert_eq!(see_other.headers()[LOCATION], "/a");
        assert_eq!(see_other.body().as_bytes().map(bytes::Bytes::len), Some(0));
    }

    proptest! {
        #[test]
        fn any_url_makes_a_location_header(url in any::<String>()) {
            prop_assert!(HeaderValue::from_str(&percent_encode(&url, SAFE)).is_ok());
        }
    }
}
