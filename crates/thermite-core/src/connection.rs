mod root_path;
mod trusted_proxies;

use std::borrow::Cow;
use std::fmt;
use std::net::SocketAddr;
#[cfg(feature = "test-client")]
use std::net::{IpAddr, Ipv4Addr};

use http::header::HOST;
use http::uri::Authority;

use crate::handshake::is_handshake;
use crate::parse::parse_authority;

pub(crate) use root_path::RootPath;
pub use trusted_proxies::{InvalidProxy, TrustedProxies};

// what the in-process server reports, standing in for a socket: Starlette's test client port, on the loopback address
#[cfg(feature = "test-client")]
pub(crate) const IN_PROCESS_CLIENT: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 50000);
#[cfg(feature = "test-client")]
pub(crate) const IN_PROCESS_SERVER: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 80);

// whether the client reached the app over TLS, which a trusted proxy or an in-process URL says, since the server speaks plain HTTP
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Scheme {
    #[default]
    Http,
    Https,
}

impl Scheme {
    // the port Starlette leaves out of a URL with this scheme
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

// what a URL is for, which Starlette writes with http:// or ws://
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    Http,
    WebSocket,
}

impl Protocol {
    fn of<Body>(request: &http::Request<Body>) -> Self {
        if is_handshake(request) {
            Self::WebSocket
        } else {
            Self::Http
        }
    }
}

// the other end of the connection a request came on
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Peer {
    Address(SocketAddr),
    // a Unix socket's peer has no address, as Starlette's `request.client` is None there
    #[cfg(unix)]
    UnixSocket,
}

impl Peer {
    #[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))] // only a Unix socket's peer has no address
    fn address(self) -> Option<SocketAddr> {
        match self {
            Self::Address(address) => Some(address),
            #[cfg(unix)]
            Self::UnixSocket => None,
        }
    }
}

impl fmt::Display for Peer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(address) => address.fmt(formatter),
            #[cfg(unix)]
            Self::UnixSocket => formatter.write_str("unix"),
        }
    }
}

// the two ends of the connection a request came on, put in its extensions by the server
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Connection {
    pub(crate) client: Peer,
    // None for a Unix socket, whose path is no host to put in a URL
    pub(crate) server: Option<SocketAddr>,
    pub(crate) scheme: Scheme,
}

impl Connection {
    pub(crate) fn new(client: SocketAddr, server: SocketAddr) -> Self {
        Self {
            client: Peer::Address(client),
            server: Some(server),
            scheme: Scheme::Http,
        }
    }

    #[cfg(unix)]
    pub(crate) fn unix_socket() -> Self {
        Self {
            client: Peer::UnixSocket,
            server: None,
            scheme: Scheme::Http,
        }
    }

    pub(crate) fn add_to<Body>(self, request: &mut http::Request<Body>) {
        request.extensions_mut().insert(self);
    }
}

/// The address of the client that sent `request`, like Starlette's `request.client`.
///
/// It is the peer of the connection, or `127.0.0.1:50000` for a request sent in process, as
/// by a test client. Behind a [trusted proxy](TrustedProxies), it is the address the proxy
/// names in `X-Forwarded-For`. `None` for a request no server received, such as one built in a
/// test, and for one that came through a Unix socket, whose peer has no address, unless a
/// proxy trusted there with `TrustedProxies::with_unix_socket` names the client.
///
/// ```
/// use thermite_core::client_address;
///
/// let request = http::Request::new(());
/// assert_eq!(client_address(&request), None);
/// ```
#[must_use]
pub fn client_address<Body>(request: &http::Request<Body>) -> Option<SocketAddr> {
    request
        .extensions()
        .get::<Connection>()
        .and_then(|connection| connection.client.address())
}

/// The scheme the client used, like Starlette's `request.url.scheme`: `http` or `https`, or `ws` or `wss` for a WebSocket handshake.
///
/// It is `https` only when a [trusted proxy](TrustedProxies) says so in `X-Forwarded-Proto`,
/// since the server itself speaks plain HTTP, or when an `InProcessServer` (with the
/// `test-client` feature) is sent an `https` or `wss` URL.
///
/// ```
/// use thermite_core::scheme;
///
/// assert_eq!(scheme(&http::Request::new(())), "http");
/// ```
#[must_use]
pub fn scheme<Body>(request: &http::Request<Body>) -> &'static str {
    scheme_for(request, Protocol::of(request))
}

// Starlette picks the scheme of a URL by its protocol and whether the request was secure
fn scheme_for<Body>(request: &http::Request<Body>, protocol: Protocol) -> &'static str {
    match (protocol, is_secure(request)) {
        (Protocol::Http, false) => "http",
        (Protocol::Http, true) => "https",
        (Protocol::WebSocket, false) => "ws",
        (Protocol::WebSocket, true) => "wss",
    }
}

// whether the client is known to have used TLS: plain HTTP may still be TLS ended by a proxy no one trusted
pub(crate) fn is_secure<Body>(request: &http::Request<Body>) -> bool {
    request
        .extensions()
        .get::<Connection>()
        .is_some_and(|connection| connection.scheme == Scheme::Https)
}

/// The prefix a proxy strips before passing the request on, like Starlette's `request.scope["root_path"]`, set by [`Server::with_root_path`](crate::Server::with_root_path).
///
/// Empty when there is none; otherwise it starts with `/` and doesn't end with one.
///
/// ```
/// use thermite_core::root_path;
///
/// assert_eq!(root_path(&http::Request::new(())), "");
/// ```
#[must_use]
pub fn root_path<Body>(request: &http::Request<Body>) -> &str {
    request
        .extensions()
        .get::<RootPath>()
        .map_or("", RootPath::as_str)
}

/// The URL the app is served at for `request`, like Starlette's `request.base_url`: the [`scheme`], the `Host` header and the [`root_path`], ending with `/`.
///
/// Without a `Host` header, or with one that is not a host and port, the server's own address
/// stands in for it, without the port when it is the scheme's default, 80 or 443, as Starlette
/// does; with neither, as on a Unix socket, `localhost`.
///
/// ```
/// use thermite_core::base_url;
///
/// let request = http::Request::builder()
///     .header("host", "example.com:8080")
///     .body(())?;
/// assert_eq!(base_url(&request), "http://example.com:8080/");
/// # Ok::<(), http::Error>(())
/// ```
#[must_use]
pub fn base_url<Body>(request: &http::Request<Body>) -> String {
    base_url_for(request, Protocol::of(request))
}

// the base URL with the scheme of an HTTP or a WebSocket URL, as Starlette's url_for writes each
pub(crate) fn base_url_for<Body>(request: &http::Request<Body>, protocol: Protocol) -> String {
    let host = host(request).unwrap_or(Cow::Borrowed("localhost"));
    format!(
        "{}://{host}{}/",
        scheme_for(request, protocol),
        root_path(request)
    )
}

/// The whole URL of `request`, like Starlette's `request.url`: the [`base_url`] without its last `/`, then the path and query.
///
/// ```
/// use thermite_core::request_url;
///
/// let request = http::Request::builder()
///     .uri("/items?q=1")
///     .header("host", "example.com")
///     .body(())?;
/// assert_eq!(request_url(&request), "http://example.com/items?q=1");
/// # Ok::<(), http::Error>(())
/// ```
#[must_use]
pub fn request_url<Body>(request: &http::Request<Body>) -> String {
    let host = host(request).unwrap_or(Cow::Borrowed("localhost"));
    url_with(request, scheme(request), &host)
}

// the URL of the request with `scheme` and `host` in place of its own, as Starlette's URL.replace writes it
pub(crate) fn url_with<Body>(request: &http::Request<Body>, scheme: &str, host: &str) -> String {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/", |path_and_query| path_and_query.as_str());
    format!("{scheme}://{host}{}{path_and_query}", root_path(request))
}

// the Host header and its parsed form, when it is a host and an optional numeric port, as Starlette's parse_host_header asks
pub(crate) fn host_header<Body>(request: &http::Request<Body>) -> Option<(&str, Authority)> {
    let mut headers = request.headers().get_all(HOST).iter();
    let (Some(header), None) = (headers.next(), headers.next()) else {
        return None;
    };
    let header = header.to_str().ok()?;
    Some((header, parse_authority(header)?))
}

// the Host header when it is a host and port, else the server's address, as Starlette's URL reads the scope
pub(crate) fn host<Body>(request: &http::Request<Body>) -> Option<Cow<'_, str>> {
    if let Some((header, _)) = host_header(request) {
        return Some(Cow::Borrowed(header));
    }
    let connection = request.extensions().get::<Connection>()?;
    // to_string brackets an IPv6 address, which the URL needs with or without the port
    let server = connection.server?.to_string();
    let default_port = format!(":{}", connection.scheme.default_port());
    Some(Cow::Owned(match server.strip_suffix(&default_port) {
        Some(without_port) => without_port.to_owned(),
        None => server,
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::header::{CONNECTION, UPGRADE};

    use super::*;

    fn received(host: Option<&str>, server: SocketAddr) -> http::Request<()> {
        let mut builder = http::Request::builder();
        if let Some(host) = host {
            builder = builder.header(HOST, host);
        }
        let mut request = builder.body(()).unwrap();
        Connection::new(IN_PROCESS_CLIENT, server).add_to(&mut request);
        request
    }

    #[test]
    fn reads_the_client_the_server_recorded() {
        let request = received(None, IN_PROCESS_SERVER);

        assert_eq!(client_address(&request), Some(IN_PROCESS_CLIENT));
        assert_eq!(
            Peer::Address(IN_PROCESS_CLIENT).to_string(),
            "127.0.0.1:50000"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_socket_names_no_client_and_no_host() {
        let mut request = http::Request::new(());
        Connection::unix_socket().add_to(&mut request);

        assert_eq!(client_address(&request), None);
        assert_eq!(base_url(&request), "http://localhost/");
        assert_eq!(Peer::UnixSocket.to_string(), "unix");
    }

    #[test]
    fn builds_the_base_url_from_the_host_header_first() {
        let server = "10.0.0.1:8000".parse().unwrap();

        assert_eq!(
            base_url(&received(Some("example.com"), server)),
            "http://example.com/"
        );
        assert_eq!(base_url(&received(None, server)), "http://10.0.0.1:8000/");
        assert_eq!(
            base_url(&received(Some(""), IN_PROCESS_SERVER)),
            "http://127.0.0.1/"
        );
        assert_eq!(
            base_url(&received(None, "[::1]:80".parse().unwrap())),
            "http://[::1]/"
        );
        assert_eq!(base_url(&http::Request::new(())), "http://localhost/");
    }

    #[test]
    fn ignores_a_host_header_that_is_not_a_host_and_port() {
        let server = "10.0.0.1:8000".parse().unwrap();

        for host in [
            "evil.com/phish?",
            "user@evil.com",
            "a b",
            "evil.com:x",
            "evil.com:65536",
        ] {
            assert_eq!(
                base_url(&received(Some(host), server)),
                "http://10.0.0.1:8000/",
                "{host}"
            );
        }
        assert_eq!(
            base_url(&received(Some("[::1]:8080"), server)),
            "http://[::1]:8080/"
        );
    }

    #[test]
    fn ignores_a_host_header_sent_twice() {
        let server = "10.0.0.1:8000".parse().unwrap();
        let mut request = received(Some("example.com"), server);
        request
            .headers_mut()
            .append(HOST, http::HeaderValue::from_static("evil.com"));

        assert_eq!(host_header(&request), None);
        assert_eq!(base_url(&request), "http://10.0.0.1:8000/");
    }

    #[test]
    fn puts_the_scheme_and_root_path_in_the_urls() {
        let mut request = received(Some("example.com"), IN_PROCESS_SERVER);
        *request.uri_mut() = "/items/5?q=1".parse().unwrap();
        request
            .extensions_mut()
            .get_mut::<Connection>()
            .unwrap()
            .scheme = Scheme::Https;
        RootPath::new("/api/v1").unwrap().add_to(&mut request);

        assert_eq!(scheme(&request), "https");
        assert_eq!(root_path(&request), "/api/v1");
        assert_eq!(base_url(&request), "https://example.com/api/v1/");
        assert_eq!(
            request_url(&request),
            "https://example.com/api/v1/items/5?q=1"
        );
    }

    #[test]
    fn drops_the_default_port_of_the_scheme_from_the_server_address() {
        let secure = |server: &str| {
            let mut request = received(None, server.parse().unwrap());
            request
                .extensions_mut()
                .get_mut::<Connection>()
                .unwrap()
                .scheme = Scheme::Https;
            base_url(&request)
        };

        assert_eq!(secure("10.0.0.1:443"), "https://10.0.0.1/");
        assert_eq!(secure("10.0.0.1:80"), "https://10.0.0.1:80/");
    }

    #[test]
    fn a_handshake_has_a_websocket_scheme() {
        let mut request = http::Request::builder()
            .header(CONNECTION, "upgrade")
            .header(UPGRADE, "websocket")
            .body(())
            .unwrap();

        assert_eq!(scheme(&request), "ws");
        let mut connection = Connection::new(IN_PROCESS_CLIENT, IN_PROCESS_SERVER);
        connection.scheme = Scheme::Https;
        connection.add_to(&mut request);
        assert_eq!(scheme(&request), "wss");
        assert_eq!(request_url(&request), "wss://127.0.0.1:80/");
    }
}
