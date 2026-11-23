use http::StatusCode;

use super::{Middleware, Next};
use crate::connection::{host_header, scheme, url_with};
use crate::handler::{Request, Response};
use crate::response::{Redirect, plain_text};

const INVALID_HOST: &str = "Invalid host header";

/// Starlette's `TrustedHostMiddleware`: answers 400 to a request whose `Host` header names none of the allowed hosts, guarding against Host header attacks.
///
/// A pattern is a host such as `example.com`, a domain wildcard such as `*.example.com`, or `*`
/// for any host. As in Starlette, a request for `example.com` is redirected to
/// `www.example.com` when only that is allowed, and WebSocket handshakes are checked too.
///
/// ```
/// use thermite_core::TrustedHostMiddleware;
///
/// let middleware = TrustedHostMiddleware::new(["example.com", "*.example.com"])?;
/// assert!(TrustedHostMiddleware::new(["example.*"]).is_err());
/// # Ok::<(), thermite_core::InvalidHostPattern>(())
/// ```
#[derive(Debug, Clone)]
pub struct TrustedHostMiddleware {
    // lowercased, as hosts are compared; none when any host is allowed
    patterns: Option<Vec<String>>,
    www_redirect: bool,
}

/// A pattern for [`TrustedHostMiddleware`] with a `*` that is neither the whole pattern nor a leading `*.`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "the allowed host `{pattern}` has a `*` that is not a domain wildcard, which must be like `*.example.com`"
)]
pub struct InvalidHostPattern {
    pattern: String,
}

impl InvalidHostPattern {
    /// The pattern as given.
    #[must_use]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }
}

impl TrustedHostMiddleware {
    /// Allows the hosts matching `patterns`, like Starlette's `allowed_hosts`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHostPattern`] for a pattern with a `*` anywhere but alone or at the
    /// start of `*.`, where Starlette fails an assertion.
    pub fn new<Pattern: AsRef<str>>(
        patterns: impl IntoIterator<Item = Pattern>,
    ) -> Result<Self, InvalidHostPattern> {
        let mut listed = Vec::new();
        let mut any = false;
        for pattern in patterns {
            let pattern = pattern.as_ref();
            let wildcard_elsewhere = pattern.chars().skip(1).any(|character| character == '*');
            if wildcard_elsewhere
                || (pattern.starts_with('*') && pattern != "*" && !pattern.starts_with("*."))
            {
                return Err(InvalidHostPattern {
                    pattern: pattern.to_owned(),
                });
            }
            any |= pattern == "*";
            listed.push(pattern.to_lowercase());
        }
        Ok(Self {
            patterns: (!any).then_some(listed),
            www_redirect: true,
        })
    }

    /// Whether a request for a host whose `www.` form is allowed is redirected there; `true` by default, as in Starlette.
    #[must_use]
    pub fn www_redirect(mut self, redirect: bool) -> Self {
        self.www_redirect = redirect;
        self
    }

    fn answer(&self, patterns: &[String], request: &Request) -> Option<Response> {
        let Some((header, host)) = parsed_host(request) else {
            return Some(plain_text(StatusCode::BAD_REQUEST, INVALID_HOST));
        };
        let mut www_allowed = false;
        for pattern in patterns {
            let wildcard = pattern
                .strip_prefix('*')
                .is_some_and(|domain| host.ends_with(domain));
            if *pattern == host || wildcard {
                return None;
            }
            www_allowed |= pattern.strip_prefix("www.") == Some(host.as_str());
        }
        if www_allowed && self.www_redirect {
            let url = url_with(request, scheme(request), &format!("www.{header}"));
            return Some(Redirect::to(url).into_response());
        }
        Some(plain_text(StatusCode::BAD_REQUEST, INVALID_HOST))
    }
}

// the Host header as sent and its host lowercased without the port
fn parsed_host(request: &Request) -> Option<(&str, String)> {
    let (header, authority) = host_header(request)?;
    Some((header, authority.host().to_lowercase()))
}

impl Middleware for TrustedHostMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        let refused = self
            .patterns
            .as_ref()
            .and_then(|patterns| self.answer(patterns, &request));
        match refused {
            Some(response) => response,
            None => next.run(request).await,
        }
    }

    fn runs_on_handshakes(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;
    use http::header::{HOST, LOCATION};

    use super::*;
    use crate::connection::RootPath;

    fn answer(middleware: &TrustedHostMiddleware, host: Option<&str>) -> Option<Response> {
        let mut builder = http::Request::builder().uri("/items/5?q=1");
        if let Some(host) = host {
            builder = builder.header(HOST, host);
        }
        let mut request = builder.body(Bytes::new()).unwrap();
        RootPath::new("/api").unwrap().add_to(&mut request);
        middleware.answer(middleware.patterns.as_deref().unwrap_or_default(), &request)
    }

    #[test]
    fn lets_through_the_hosts_it_allows() {
        let middleware =
            TrustedHostMiddleware::new(["Example.com", "*.example.com", "[::1]"]).unwrap();

        for host in [
            "example.com",
            "EXAMPLE.com:8080",
            "a.example.com",
            "a.b.example.com",
            "[::1]:80",
        ] {
            assert!(answer(&middleware, Some(host)).is_none(), "{host}");
        }
    }

    #[test]
    fn answers_400_to_any_other_host() {
        let middleware = TrustedHostMiddleware::new(["example.com", "*.example.com"]).unwrap();

        for host in [
            Some("evil.com"),
            Some("example.com.evil"),
            Some(""),
            Some("example.com:abc"),
            Some("a@example.com"),
            None,
        ] {
            let response = answer(&middleware, host).unwrap_or_default();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{host:?}");
            assert_eq!(response.body().as_bytes().unwrap(), INVALID_HOST);
        }
    }

    #[test]
    fn redirects_to_the_www_host_when_only_that_is_allowed() {
        let middleware = TrustedHostMiddleware::new(["www.example.com"]).unwrap();

        let response = answer(&middleware, Some("example.com:8080")).unwrap();
        let refused = answer(&middleware.www_redirect(false), Some("example.com")).unwrap();

        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            response.headers()[LOCATION],
            "http://www.example.com:8080/api/items/5?q=1"
        );
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn refuses_a_wildcard_that_is_not_a_leading_domain() {
        for pattern in ["a.*.com", "*example.com", "example.*", "**", "\u{e9}*"] {
            assert_eq!(
                TrustedHostMiddleware::new([pattern]).unwrap_err().pattern(),
                pattern
            );
        }
        assert!(
            TrustedHostMiddleware::new(["*"])
                .unwrap()
                .patterns
                .is_none()
        );
        assert_eq!(
            TrustedHostMiddleware::new(["a*"]).unwrap_err().to_string(),
            "the allowed host `a*` has a `*` that is not a domain wildcard, which must be like `*.example.com`"
        );
    }
}
