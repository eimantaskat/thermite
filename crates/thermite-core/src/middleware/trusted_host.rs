use super::host_patterns::{HostPatterns, InvalidHostPattern, invalid_host, parsed_host};
use super::{Middleware, Next};
use crate::connection::{scheme, url_with};
use crate::handler::{Request, Response};
use crate::response::Redirect;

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
    hosts: HostPatterns,
    www_redirect: bool,
}

impl TrustedHostMiddleware {
    /// Allows the hosts matching `patterns`, like Starlette's `allowed_hosts`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHostPattern::MisplacedWildcard`] for a pattern with a `*` anywhere but
    /// alone or at the start of `*.`, where Starlette fails an assertion.
    /// Returns [`InvalidHostPattern::NotAHost`] for a pattern that is not a host without a port,
    /// such as `example.com:8000` or `*.`, [`InvalidHostPattern::EmptyPattern`] for a pattern `""`, which no host matches, and
    /// [`InvalidHostPattern::NoHosts`] when `patterns` is empty.
    pub fn new<Pattern: AsRef<str>>(
        patterns: impl IntoIterator<Item = Pattern>,
    ) -> Result<Self, InvalidHostPattern> {
        Ok(Self {
            hosts: HostPatterns::new(patterns)?,
            www_redirect: true,
        })
    }

    /// Whether a request for a host whose `www.` form is allowed is redirected there; `true` by default, as in Starlette.
    #[must_use]
    pub fn www_redirect(mut self, redirect: bool) -> Self {
        self.www_redirect = redirect;
        self
    }

    fn answer(&self, request: &Request) -> Option<Response> {
        if self.hosts.allows_any() {
            return None;
        }
        let Some((header, host, _)) = parsed_host(request) else {
            return Some(invalid_host());
        };
        if self.hosts.allows(&host) {
            return None;
        }
        if self.www_redirect && self.hosts.lists_www_of(&host) {
            let url = url_with(request, scheme(request), &format!("www.{header}"));
            return Some(Redirect::to(url).into_response());
        }
        Some(invalid_host())
    }
}

impl Middleware for TrustedHostMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        match self.answer(&request) {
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
    use http::StatusCode;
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
        middleware.answer(&request)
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
            assert_eq!(response.body().as_bytes().unwrap(), "Invalid host header");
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
    fn lets_any_request_through_for_a_lone_star() {
        let middleware = TrustedHostMiddleware::new(["*"]).unwrap();

        assert!(answer(&middleware, Some("evil.com")).is_none());
        assert!(answer(&middleware, None).is_none());
        assert!(TrustedHostMiddleware::new(["example.*"]).is_err());
        assert_eq!(
            TrustedHostMiddleware::new::<&str>([]).unwrap_err(),
            InvalidHostPattern::NoHosts
        );
    }
}
