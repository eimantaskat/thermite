use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use http::header::HOST;
use http::uri::Authority;

// what the in-process server reports, standing in for a socket: Starlette's test client port, on the loopback address
pub(crate) const IN_PROCESS_CLIENT: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 50000);
pub(crate) const IN_PROCESS_SERVER: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 80);

// the two ends of the connection a request came on, put in its extensions by the server
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Connection {
    pub(crate) client: SocketAddr,
    pub(crate) server: SocketAddr,
}

impl Connection {
    pub(crate) fn add_to<Body>(self, request: &mut http::Request<Body>) {
        request.extensions_mut().insert(self);
    }
}

/// The address of the client that sent `request`, like Starlette's `request.client`.
///
/// It is the peer of the connection, or `127.0.0.1:50000` for a request sent in process, as
/// by a test client. `None` for a request no server received, such as one built in a test.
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
        .map(|connection| connection.client)
}

/// The URL the app is served at for `request`, like Starlette's `request.base_url`: `http://` and the `Host` header, ending with `/`.
///
/// Without a `Host` header, or with one that is not a host and port, the server's own address
/// stands in for it, without the port when it is 80, as Starlette does; with neither, `localhost`.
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
    let host = request
        .headers()
        .get(HOST)
        .and_then(|host| host.to_str().ok())
        .filter(|host| !host.contains('@') && host.parse::<Authority>().is_ok());
    match (host, request.extensions().get::<Connection>()) {
        (Some(host), _) => format!("http://{host}/"),
        (None, Some(connection)) => {
            // to_string brackets an IPv6 address, which the URL needs with or without the port
            let server = connection.server.to_string();
            let server = server.strip_suffix(":80").unwrap_or(&server);
            format!("http://{server}/")
        }
        (None, None) => "http://localhost/".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn received(host: Option<&str>, server: SocketAddr) -> http::Request<()> {
        let mut builder = http::Request::builder();
        if let Some(host) = host {
            builder = builder.header(HOST, host);
        }
        let mut request = builder.body(()).unwrap();
        Connection {
            client: IN_PROCESS_CLIENT,
            server,
        }
        .add_to(&mut request);
        request
    }

    #[test]
    fn reads_the_client_the_server_recorded() {
        let request = received(None, IN_PROCESS_SERVER);

        assert_eq!(client_address(&request), Some(IN_PROCESS_CLIENT));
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

        for host in ["evil.com/phish?", "user@evil.com", "a b"] {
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
}
