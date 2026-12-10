use http::header::{HOST, ORIGIN};
use http::{HeaderMap, StatusCode};

use crate::parse::parse_authority;

/// Which pages a browser may open a WebSocket from, checked against the handshake's `Origin` header; the same origin by default.
///
/// A browser sends `Origin` with every handshake and lets any page open a WebSocket to any
/// server, so a server that does not check it can be driven by a page of another origin, with
/// the cookies the browser sends there and from where the user's browser sits. A handshake
/// whose origin is not allowed is refused with 403; one with no `Origin` comes from a client
/// that is not a browser and is let through, and one whose `Origin` is not an origin, or is
/// sent twice, is refused with 400.
///
/// The same origin is a page served from the host and port the handshake's `Host` header
/// names. When a [trusted proxy](crate::TrustedProxies) says the client used `https`, the page
/// must be `https` too; otherwise it may be `http` or `https`, since a proxy no one trusted may
/// have ended TLS in front of the app. The proxy passes the client's own `Host` on, as it does
/// for every URL the app writes; checking it without a single valid `Host` header answers
/// 400. A listed origin is
/// matched with its scheme. A page that points a host name of its own at the app's address
/// (DNS rebinding) sends that name in both headers and passes as the same origin, so an app
/// reached by its place on the network, such as one on `localhost`, also adds
/// [`TrustedHostMiddleware`](crate::TrustedHostMiddleware), which runs on handshakes first.
///
/// ```
/// use thermite_core::WebSocketOrigins;
///
/// let same = WebSocketOrigins::default();
/// assert_eq!(same, WebSocketOrigins::same_origin());
/// let partner = WebSocketOrigins::listed(["https://app.example.com"])?;
/// let both = WebSocketOrigins::same_origin().with("https://app.example.com")?;
/// assert!(WebSocketOrigins::listed(["https://app.example.com/"]).is_err());
/// # let _ = (partner, both);
/// # Ok::<(), thermite_core::InvalidOrigin>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct WebSocketOrigins(Allowed);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Allowed {
    Any,
    Only {
        same_origin: SameOrigin,
        listed: Vec<Origin>,
    },
}

impl Default for Allowed {
    fn default() -> Self {
        Self::Only {
            same_origin: SameOrigin::Allowed,
            listed: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SameOrigin {
    Allowed,
    Refused,
}

// lowercased, with the port the scheme leaves out filled in, so equal origins compare equal
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

/// An origin given to [`WebSocketOrigins`] that it cannot use.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidOrigin {
    /// Not an origin, such as one with a path, a trailing `/` or no scheme, which no browser sends and so would never match.
    #[error(
        "the WebSocket origin `{origin}` is not an origin, which is a scheme, a host and an optional port such as `https://example.com:8443`, with no path"
    )]
    Malformed {
        /// The origin as given.
        origin: String,
    },
    /// An origin added to [`WebSocketOrigins::any`], which already allows it.
    #[error(
        "the WebSocket origin `{origin}` is added to any origin, which already allows it; list the origins instead"
    )]
    AddedToAny {
        /// The origin as given.
        origin: String,
    },
}

impl WebSocketOrigins {
    /// Allows only pages served from the host and port of the handshake's `Host` header, which is the default.
    #[must_use]
    pub fn same_origin() -> Self {
        Self::default()
    }

    /// Allows every page, as Starlette and uvicorn do, for a WebSocket that gives nothing a cookie or the user's place on the network would.
    #[must_use]
    pub fn any() -> Self {
        Self(Allowed::Any)
    }

    /// Allows only `origins`, such as `https://app.example.com`, and not the same origin unless it is among them.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidOrigin::Malformed`] for an entry that is not an origin.
    pub fn listed<Entry: AsRef<str>>(
        origins: impl IntoIterator<Item = Entry>,
    ) -> Result<Self, InvalidOrigin> {
        let listed = origins
            .into_iter()
            .map(|origin| parse_listed(origin.as_ref()))
            .collect::<Result<_, _>>()?;
        Ok(Self(Allowed::Only {
            same_origin: SameOrigin::Refused,
            listed,
        }))
    }

    /// These origins with `origin` allowed too.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidOrigin::Malformed`] when `origin` is not an origin, and
    /// [`InvalidOrigin::AddedToAny`] when these are [`any`](Self::any).
    pub fn with(mut self, origin: impl AsRef<str>) -> Result<Self, InvalidOrigin> {
        let given = origin.as_ref();
        let parsed = parse_listed(given)?;
        match &mut self.0 {
            Allowed::Any => {
                return Err(InvalidOrigin::AddedToAny {
                    origin: given.to_owned(),
                });
            }
            Allowed::Only { listed, .. } => listed.push(parsed),
        }
        Ok(self)
    }

    // the status a handshake with these `headers` is refused with, `secure` when the client is known to have used TLS
    pub(crate) fn check(&self, headers: &HeaderMap, secure: bool) -> Result<(), StatusCode> {
        let mut values = headers.get_all(ORIGIN).iter();
        let value = match (values.next(), values.next()) {
            (None, _) => return Ok(()),
            (Some(value), None) => value,
            (Some(_), Some(_)) => return Err(StatusCode::BAD_REQUEST),
        };
        let text = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
        // what a sandboxed page or a local file sends, which names no origin to allow
        let origin = if text == "null" {
            None
        } else {
            Some(parse_origin(text).ok_or(StatusCode::BAD_REQUEST)?)
        };
        let Allowed::Only {
            same_origin,
            listed,
        } = &self.0
        else {
            return Ok(());
        };
        let Some(origin) = origin else {
            return Err(StatusCode::FORBIDDEN);
        };
        if listed.contains(&origin) {
            return Ok(());
        }
        match same_origin {
            SameOrigin::Allowed if is_same_origin(&origin, headers, secure)? => Ok(()),
            SameOrigin::Allowed | SameOrigin::Refused => Err(StatusCode::FORBIDDEN),
        }
    }
}

fn parse_listed(text: &str) -> Result<Origin, InvalidOrigin> {
    parse_origin(text).ok_or_else(|| InvalidOrigin::Malformed {
        origin: text.to_owned(),
    })
}

// an origin as RFC 6454 serializes it: a scheme, `://`, and a host with an optional port
fn parse_origin(text: &str) -> Option<Origin> {
    let (scheme, authority) = text.split_once("://")?;
    let mut characters = scheme.chars();
    let valid_scheme = characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters
            .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character));
    if !valid_scheme {
        return None;
    }
    let authority = parse_authority(authority)?;
    let scheme = scheme.to_ascii_lowercase();
    let port = authority.port_u16().or_else(|| default_port(&scheme));
    Some(Origin {
        host: authority.host().to_ascii_lowercase(),
        port,
        scheme,
    })
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

/// What a route or router takes as its [`WebSocketOrigins`]: the origins, or the `Result` of building them.
///
/// Given the `Result`, as `WebSocketOrigins::listed([...])` returns it, an origin that is not
/// one fails as [`RouteError::InvalidWebSocketOrigin`](crate::RouteError::InvalidWebSocketOrigin)
/// when the origins are set on the router, or when a route given them is added.
pub trait IntoWebSocketOrigins: sealed::Sealed {
    /// The origins, or why they could not be built.
    ///
    /// # Errors
    ///
    /// Returns the [`InvalidOrigin`] the origins were built with.
    fn into_websocket_origins(self) -> Result<WebSocketOrigins, InvalidOrigin>;
}

impl IntoWebSocketOrigins for WebSocketOrigins {
    fn into_websocket_origins(self) -> Result<WebSocketOrigins, InvalidOrigin> {
        Ok(self)
    }
}

impl IntoWebSocketOrigins for Result<WebSocketOrigins, InvalidOrigin> {
    fn into_websocket_origins(self) -> Result<WebSocketOrigins, InvalidOrigin> {
        self
    }
}

// only the two forms above, so the trait can grow without breaking an implementation elsewhere
mod sealed {
    pub trait Sealed {}

    impl Sealed for super::WebSocketOrigins {}

    impl Sealed for Result<super::WebSocketOrigins, super::InvalidOrigin> {}
}

// over TLS the page is https; otherwise the scheme the client used is not known, so a Host header without a port names the port the origin's scheme leaves out
fn is_same_origin(origin: &Origin, headers: &HeaderMap, secure: bool) -> Result<bool, StatusCode> {
    let mut values = headers.get_all(HOST).iter();
    let host = match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok().and_then(parse_authority),
        _ => None,
    }
    .ok_or(StatusCode::BAD_REQUEST)?;
    // only a page is served from the app, and a page is served over http or https
    let page_schemes: &[&str] = if secure {
        &["https"]
    } else {
        &["http", "https"]
    };
    if !page_schemes.contains(&origin.scheme.as_str()) {
        return Ok(false);
    }
    let port = host.port_u16().or_else(|| default_port(&origin.scheme));
    Ok(host.host().eq_ignore_ascii_case(&origin.host) && port == origin.port)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    fn check(origins: &WebSocketOrigins, origin: &'static str, host: &'static str) -> StatusCode {
        match origins.check(&headers(&[("origin", origin), ("host", host)]), false) {
            Ok(()) => StatusCode::SWITCHING_PROTOCOLS,
            Err(status) => status,
        }
    }

    #[test]
    fn the_same_origin_is_the_host_and_port_of_the_host_header_whatever_the_scheme() {
        let same = WebSocketOrigins::same_origin();
        let allowed = [
            ("https://example.com", "example.com"),
            ("http://example.com", "example.com"),
            ("https://EXAMPLE.com", "example.COM"),
            ("https://example.com", "example.com:443"),
            ("http://example.com", "example.com:80"),
            ("http://localhost:8000", "localhost:8000"),
            ("https://[::1]:8443", "[::1]:8443"),
        ];
        let refused = [
            ("https://evil.com", "example.com"),
            ("https://example.com.evil.com", "example.com"),
            ("https://sub.example.com", "example.com"),
            ("https://example.com:8443", "example.com"),
            ("https://example.com", "example.com:80"),
            ("http://localhost:8001", "localhost:8000"),
            ("chrome-extension://abc", "abc:443"),
            ("chrome-extension://abc:9", "abc:9"),
            ("capacitor://localhost", "localhost"),
            ("wss://example.com", "example.com"),
            ("null", "example.com"),
        ];

        for (origin, host) in allowed {
            assert_eq!(
                check(&same, origin, host),
                StatusCode::SWITCHING_PROTOCOLS,
                "{origin} {host}"
            );
        }
        for (origin, host) in refused {
            assert_eq!(
                check(&same, origin, host),
                StatusCode::FORBIDDEN,
                "{origin} {host}"
            );
        }
    }

    #[test]
    fn over_tls_the_same_origin_is_an_https_page_on_the_host_and_port() {
        let same = WebSocketOrigins::same_origin();
        let over_tls = |origin: &'static str, host: &'static str| {
            same.check(&headers(&[("origin", origin), ("host", host)]), true)
        };

        for (origin, host) in [
            ("https://example.com", "example.com"),
            ("https://example.com", "example.com:443"),
            ("https://example.com:8443", "example.com:8443"),
        ] {
            assert_eq!(over_tls(origin, host), Ok(()), "{origin} {host}");
        }
        for (origin, host) in [
            ("http://example.com", "example.com"),
            ("http://example.com", "example.com:80"),
            ("http://example.com:8443", "example.com:8443"),
            ("https://example.com", "example.com:80"),
        ] {
            assert_eq!(
                over_tls(origin, host),
                Err(StatusCode::FORBIDDEN),
                "{origin} {host}"
            );
        }
        let listed = WebSocketOrigins::listed(["http://localhost:3000"]).unwrap();
        assert_eq!(
            listed.check(
                &headers(&[("origin", "http://localhost:3000"), ("host", "example.com")]),
                true
            ),
            Ok(())
        );
    }

    #[test]
    fn lets_through_a_handshake_without_an_origin() {
        for origins in [
            WebSocketOrigins::same_origin(),
            WebSocketOrigins::listed::<&str>([]).unwrap(),
        ] {
            assert_eq!(origins.check(&HeaderMap::new(), false), Ok(()));
        }
    }

    #[test]
    fn refuses_an_origin_that_is_not_one_or_is_sent_twice_with_400() {
        for origins in [WebSocketOrigins::same_origin(), WebSocketOrigins::any()] {
            for origin in ["example.com", "https://example.com/", "https://", "*", ""] {
                assert_eq!(
                    check(&origins, origin, "example.com"),
                    StatusCode::BAD_REQUEST,
                    "{origin}"
                );
            }
            let twice = headers(&[
                ("origin", "https://example.com"),
                ("origin", "https://example.com"),
                ("host", "example.com"),
            ]);
            assert_eq!(origins.check(&twice, false), Err(StatusCode::BAD_REQUEST));
            let mut latin1 = headers(&[("host", "example.com")]);
            latin1.insert(
                ORIGIN,
                HeaderValue::from_bytes(b"https://\xe9.com").unwrap(),
            );
            assert_eq!(origins.check(&latin1, false), Err(StatusCode::BAD_REQUEST));
        }
    }

    #[test]
    fn refuses_the_same_origin_without_a_host_to_compare_with_400() {
        let same = WebSocketOrigins::same_origin();

        assert_eq!(
            same.check(&headers(&[("origin", "https://example.com")]), false),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            check(&same, "https://example.com", "user@example.com"),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            check(&same, "https://example.com", "example.com:65536"),
            StatusCode::BAD_REQUEST
        );
        let twice = headers(&[
            ("origin", "https://example.com"),
            ("host", "example.com"),
            ("host", "evil.com"),
        ]);
        assert_eq!(same.check(&twice, false), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn a_listed_origin_is_matched_with_its_scheme_and_replaces_the_same_origin() {
        let listed =
            WebSocketOrigins::listed(["https://App.example.com", "http://localhost:3000"]).unwrap();

        assert_eq!(
            check(&listed, "https://app.example.com", "api.example.com"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            check(&listed, "https://app.example.com:443", "api.example.com"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            check(&listed, "http://localhost:3000", "localhost:8000"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        for (origin, host) in [
            ("http://app.example.com", "api.example.com"),
            ("https://app.example.com:8443", "api.example.com"),
            ("https://api.example.com", "api.example.com"),
            ("null", "api.example.com"),
        ] {
            assert_eq!(
                check(&listed, origin, host),
                StatusCode::FORBIDDEN,
                "{origin}"
            );
        }
    }

    #[test]
    fn with_adds_an_origin_beside_the_same_origin() {
        let both = WebSocketOrigins::same_origin()
            .with("https://app.example.com")
            .unwrap();

        assert_eq!(
            check(&both, "https://app.example.com", "api.example.com"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            check(&both, "https://api.example.com", "api.example.com"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            check(&both, "https://evil.com", "api.example.com"),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn any_allows_every_origin_null_included() {
        let any = WebSocketOrigins::any();

        assert_eq!(
            check(&any, "https://evil.com", "example.com"),
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(any.check(&headers(&[("origin", "null")]), false), Ok(()));
    }

    #[test]
    fn refuses_to_list_what_is_not_an_origin() {
        for origin in [
            "app.example.com",
            "https://app.example.com/",
            "https://app.example.com/chat",
            "https://app.example.com?x=1",
            "https://user@app.example.com",
            "https://app.example.com:",
            "https://app.example.com:http",
            "https://app.example.com:65536",
            "https://:443",
            "1https://app.example.com",
            "ht_tp://app.example.com",
            "://app.example.com",
            "null",
            "*",
        ] {
            let error = WebSocketOrigins::listed([origin]).unwrap_err();
            assert_eq!(
                error,
                InvalidOrigin::Malformed {
                    origin: origin.to_owned()
                }
            );
            assert_eq!(
                WebSocketOrigins::same_origin().with(origin).unwrap_err(),
                error
            );
        }
        assert_eq!(
            WebSocketOrigins::listed(["https://example.com", "nope"])
                .unwrap_err()
                .to_string(),
            "the WebSocket origin `nope` is not an origin, which is a scheme, a host and an optional port such as `https://example.com:8443`, with no path"
        );
    }

    #[test]
    fn refuses_to_add_an_origin_to_any() {
        let error = WebSocketOrigins::any()
            .with("https://app.example.com")
            .unwrap_err();

        assert_eq!(
            error,
            InvalidOrigin::AddedToAny {
                origin: "https://app.example.com".to_owned()
            }
        );
        assert_eq!(
            error.to_string(),
            "the WebSocket origin `https://app.example.com` is added to any origin, which already allows it; list the origins instead"
        );
    }
}
