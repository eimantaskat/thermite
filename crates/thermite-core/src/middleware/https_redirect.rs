use std::borrow::Cow;

use http::StatusCode;
use http::uri::Authority;

use super::{Middleware, Next};
use crate::connection::{host, scheme, url_with};
use crate::handler::{Request, Response};
use crate::response::{Redirect, plain_text};

/// Starlette's `HTTPSRedirectMiddleware`: redirects every `http` request to `https`, and every `ws` handshake to `wss`, with a `307`.
///
/// The port is dropped when it is 80 or 443. Behind a proxy that ends TLS, the server sees
/// plain HTTP, so it needs the proxy among its [trusted proxies](crate::TrustedProxies) for
/// `X-Forwarded-Proto` to tell it the request was `https`.
///
/// ```
/// use thermite_core::HttpsRedirectMiddleware;
///
/// let middleware = HttpsRedirectMiddleware::new();
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct HttpsRedirectMiddleware;

impl HttpsRedirectMiddleware {
    /// The middleware, which has no settings.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

fn redirect(request: &Request) -> Option<Response> {
    let secure = match scheme(request) {
        "http" => "https",
        "ws" => "wss",
        _ => return None,
    };
    let Some(host) = host(request).filter(|host| !host.is_empty()) else {
        return Some(plain_text(StatusCode::BAD_REQUEST, "Invalid host header"));
    };
    let host = match host.parse::<Authority>() {
        Ok(authority) if matches!(authority.port_u16(), Some(80 | 443)) => {
            Cow::Owned(authority.host().to_owned())
        }
        _ => host,
    };
    Some(Redirect::to(url_with(request, secure, &host)).into_response())
}

impl Middleware for HttpsRedirectMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        match redirect(&request) {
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

    fn location(request: &Request) -> String {
        let response = redirect(request).unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    #[test]
    fn redirects_to_https_dropping_the_default_ports() {
        for (host, expected) in [
            (Some("example.com"), "https://example.com/items/5?a=1"),
            (Some("example.com:80"), "https://example.com/items/5?a=1"),
            (Some("example.com:443"), "https://example.com/items/5?a=1"),
            (
                Some("example.com:8080"),
                "https://example.com:8080/items/5?a=1",
            ),
            (Some("[::1]:80"), "https://[::1]/items/5?a=1"),
            (None, "https://127.0.0.1/items/5?a=1"),
        ] {
            assert_eq!(location(&request(host, Scheme::Http)), expected, "{host:?}");
        }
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

        assert_eq!(location(&handshake), "wss://example.com/api/items/5?a=1");
    }

    #[test]
    fn lets_a_secure_request_through_and_refuses_one_without_a_host() {
        let unreceived = http::Request::new(Bytes::new());

        assert!(redirect(&request(Some("example.com"), Scheme::Https)).is_none());
        assert_eq!(
            redirect(&unreceived).unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
}
