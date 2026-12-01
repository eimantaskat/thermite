mod hsts;

use http::header::STRICT_TRANSPORT_SECURITY;
use http::{HeaderMap, HeaderValue};

pub use hsts::{Hsts, InvalidHsts};

use super::host_patterns::{HostPatterns, InvalidHostPattern, invalid_host, parsed_host};
use super::{Middleware, Next};
use crate::connection::{scheme, url_with};
use crate::handler::{Request, Response};
use crate::response::Redirect;

/// Starlette's `HTTPSRedirectMiddleware`, for the hosts it is given: redirects every `http` request to `https`, and every `ws` handshake to `wss`, with a `307`.
///
/// The redirect is built from the `Host` header, so the middleware takes the same host patterns
/// as [`TrustedHostMiddleware`](crate::TrustedHostMiddleware) and answers a plain request for
/// any other host, or with no `Host` header, with a 400 `Invalid host header`, where Starlette
/// would redirect it to whatever host it names. `*` allows any host, so the redirect may then
/// lead wherever the client's `Host` says. A
/// request already over `https` passes whatever its host. The port is dropped when it is 80 or
/// 443. Behind a proxy that ends TLS, the server sees plain HTTP, so it needs the proxy among
/// its [trusted proxies](crate::TrustedProxies) for `X-Forwarded-Proto` to tell it the request
/// was `https`. With [`hsts`](Self::hsts), the responses it lets through, over `https` or
/// `wss`, also tell the browser to use only `https` from then on.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::{Hsts, HttpsRedirectMiddleware};
///
/// let middleware = HttpsRedirectMiddleware::new(["example.com", "*.example.com"])?
///     .hsts(Hsts::new(Duration::from_hours(365 * 24)));
/// assert!(HttpsRedirectMiddleware::new(["example.*"]).is_err());
/// # Ok::<(), thermite_core::InvalidHostPattern>(())
/// ```
#[derive(Debug, Clone)]
pub struct HttpsRedirectMiddleware {
    hosts: HostPatterns,
    hsts: Option<HeaderValue>,
}

impl HttpsRedirectMiddleware {
    /// Redirects plain requests for the hosts matching `patterns`, written as for [`TrustedHostMiddleware::new`](crate::TrustedHostMiddleware::new).
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHostPattern::MisplacedWildcard`] for a pattern with a `*` anywhere but
    /// alone or at the start of `*.`.
    /// Returns [`InvalidHostPattern::NotAHost`] for a pattern that is not a host without a port,
    /// such as `example.com:8000` or `*.`, [`InvalidHostPattern::EmptyPattern`] for a pattern `""`, which no host matches, and
    /// [`InvalidHostPattern::NoHosts`] when `patterns` is empty.
    pub fn new<Pattern: AsRef<str>>(
        patterns: impl IntoIterator<Item = Pattern>,
    ) -> Result<Self, InvalidHostPattern> {
        Ok(Self {
            hosts: HostPatterns::new(patterns)?,
            hsts: None,
        })
    }

    /// Sends `Strict-Transport-Security` on every response it lets through, those to requests over `https` and handshakes over `wss`; none is sent by default.
    ///
    /// A response that already has the header keeps its own, and a second call replaces the
    /// first. The redirects and 400s over plain `http` get none, as a browser ignores it there,
    /// and neither do the answers of a middleware added after this one, which runs before it,
    /// nor those the server gives by itself, such as a 413 or a timeout's 408.
    #[must_use]
    pub fn hsts(mut self, hsts: Hsts) -> Self {
        self.hsts = hsts.to_header_value();
        self
    }

    fn add_hsts(&self, headers: &mut HeaderMap) {
        if let Some(hsts) = &self.hsts {
            headers
                .entry(STRICT_TRANSPORT_SECURITY)
                .or_insert_with(|| hsts.clone());
        }
    }

    fn redirect(&self, request: &Request) -> Option<Response> {
        let secure = match scheme(request) {
            "http" => "https",
            "ws" => "wss",
            _ => return None,
        };
        let Some((header, host, port)) = parsed_host(request) else {
            return Some(invalid_host());
        };
        if !self.hosts.allows(&host) {
            return Some(invalid_host());
        }
        let host = match port {
            Some(80 | 443) => header.rsplit_once(':').map_or(header, |(host, _)| host),
            _ => header,
        };
        Some(Redirect::to(url_with(request, secure, host)).into_response())
    }
}

impl Middleware for HttpsRedirectMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        if let Some(response) = self.redirect(&request) {
            return response;
        }
        let mut response = next.run(request).await;
        self.add_hsts(response.headers_mut());
        response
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
    use http::header::{CONNECTION, HOST, LOCATION, UPGRADE};

    use super::*;
    use crate::connection::{Connection, IN_PROCESS_CLIENT, IN_PROCESS_SERVER, RootPath, Scheme};

    fn request(host: Option<&str>, scheme: Scheme) -> Request {
        let mut builder = http::Request::builder().uri("/items/5?a=1");
        if let Some(host) = host {
            builder = builder.header(HOST, host);
        }
        let mut request = builder.body(Bytes::new()).unwrap();
        let mut connection = Connection::new(IN_PROCESS_CLIENT, IN_PROCESS_SERVER);
        connection.scheme = scheme;
        connection.add_to(&mut request);
        request
    }

    fn middleware() -> HttpsRedirectMiddleware {
        HttpsRedirectMiddleware::new(["Example.com", "*.example.com", "[::1]"]).unwrap()
    }

    fn location(middleware: &HttpsRedirectMiddleware, request: &Request) -> String {
        let response = middleware.redirect(request).unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    #[test]
    fn redirects_a_listed_host_to_https_dropping_the_default_ports() {
        for (host, expected) in [
            ("example.com", "https://example.com/items/5?a=1"),
            ("EXAMPLE.com", "https://EXAMPLE.com/items/5?a=1"),
            ("example.com:80", "https://example.com/items/5?a=1"),
            ("example.com:443", "https://example.com/items/5?a=1"),
            ("example.com:8080", "https://example.com:8080/items/5?a=1"),
            ("api.example.com", "https://api.example.com/items/5?a=1"),
            ("[::1]:80", "https://[::1]/items/5?a=1"),
        ] {
            let request = request(Some(host), Scheme::Http);
            assert_eq!(location(&middleware(), &request), expected, "{host}");
        }
    }

    #[test]
    fn answers_400_to_a_plain_request_for_any_other_host() {
        for host in [
            Some("evil.com"),
            Some("example.com.evil"),
            Some("evil.com:80"),
            Some(""),
            Some("example.com:abc"),
            Some("a@example.com"),
            Some("example.com/evil"),
            None,
        ] {
            let response = middleware().redirect(&request(host, Scheme::Http)).unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{host:?}");
            assert_eq!(response.body().as_bytes().unwrap(), "Invalid host header");
            assert!(response.headers().get(LOCATION).is_none());
        }
    }

    #[test]
    fn redirects_any_host_for_a_lone_star() {
        let any = HttpsRedirectMiddleware::new(["*"]).unwrap();

        assert_eq!(
            location(&any, &request(Some("evil.com"), Scheme::Http)),
            "https://evil.com/items/5?a=1"
        );
        assert_eq!(
            any.redirect(&request(None, Scheme::Http)).unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn keeps_the_root_path_and_redirects_a_handshake_to_wss() {
        let mut handshake = request(Some("example.com"), Scheme::Http);
        handshake
            .headers_mut()
            .insert(CONNECTION, "upgrade".parse().unwrap());
        handshake
            .headers_mut()
            .insert(UPGRADE, "websocket".parse().unwrap());
        RootPath::new("/api").unwrap().add_to(&mut handshake);

        assert_eq!(
            location(&middleware(), &handshake),
            "wss://example.com/api/items/5?a=1"
        );
    }

    #[test]
    fn lets_a_secure_request_through_whatever_its_host() {
        for host in [Some("example.com"), Some("evil.com"), None] {
            assert!(
                middleware()
                    .redirect(&request(host, Scheme::Https))
                    .is_none()
            );
        }
    }

    #[test]
    fn adds_hsts_only_when_set_and_keeps_a_value_already_there() {
        let year = std::time::Duration::from_hours(365 * 24);
        let hsts = middleware().hsts(Hsts::new(year).include_subdomains());
        let mut own = HeaderMap::new();
        own.insert(
            STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=0"),
        );
        let mut missing = HeaderMap::new();
        let mut unset = HeaderMap::new();

        hsts.add_hsts(&mut missing);
        hsts.add_hsts(&mut own);
        middleware().add_hsts(&mut unset);

        assert_eq!(
            missing[STRICT_TRANSPORT_SECURITY],
            "max-age=31536000; includeSubDomains"
        );
        assert_eq!(own[STRICT_TRANSPORT_SECURITY], "max-age=0");
        assert!(unset.is_empty());
    }

    #[test]
    fn refuses_a_misplaced_wildcard_and_an_empty_list() {
        assert!(HttpsRedirectMiddleware::new(["example.*"]).is_err());
        assert_eq!(
            HttpsRedirectMiddleware::new::<&str>([]).unwrap_err(),
            InvalidHostPattern::NoHosts
        );
    }
}
