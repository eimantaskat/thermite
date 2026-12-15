use std::net::{IpAddr, SocketAddr};

use http::HeaderMap;
use http::header::HeaderName;

use super::{Connection, Peer, Scheme};

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");

/// The proxies whose `X-Forwarded-For` and `X-Forwarded-Proto` headers the server believes.
///
/// A request from one of them gets its [client address](crate::client_address) and
/// [scheme](crate::scheme) from those headers; a
/// request from anywhere else keeps its own, so a client can't pretend to be someone else.
/// [`Server::with_trusted_proxies`](crate::Server::with_trusted_proxies) sets them; by default
/// the server trusts none. A peer on a Unix socket has no address, so only
/// `with_unix_socket`, on Unix systems, trusts it.
///
/// ```
/// use thermite_core::TrustedProxies;
///
/// let proxies = TrustedProxies::new(["127.0.0.1", "10.0.0.0/8", "::1"])?;
/// assert!(TrustedProxies::new(["proxy.local"]).is_err());
/// # Ok::<(), thermite_core::InvalidProxy>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    any: bool,
    networks: Vec<Network>,
    #[cfg(unix)]
    unix_socket: UnixSocketPeers,
}

// whether the peer of a Unix socket is believed, which no address or `*` says
#[cfg(unix)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum UnixSocketPeers {
    #[default]
    Untrusted,
    Trusted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    address: IpAddr,
    prefix: u8,
}

impl Network {
    fn parse(entry: &str) -> Option<Self> {
        let (address, prefix) = match entry.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (entry, None),
        };
        let address: IpAddr = address.parse().ok()?;
        let longest = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix.parse().ok().filter(|prefix| *prefix <= longest)?,
            None => longest,
        };
        // trusts compares a peer's canonical form, so an IPv4-mapped entry is kept as IPv4 too
        match address.to_canonical() {
            IpAddr::V4(mapped) if address.is_ipv6() && prefix >= 96 => Some(Self {
                address: IpAddr::V4(mapped),
                prefix: prefix - 96,
            }),
            _ => Some(Self { address, prefix }),
        }
    }

    fn contains(self, address: IpAddr) -> bool {
        match (self.address, address) {
            (IpAddr::V4(own), IpAddr::V4(other)) => same_prefix(
                own.to_bits().into(),
                other.to_bits().into(),
                self.prefix,
                32,
            ),
            (IpAddr::V6(own), IpAddr::V6(other)) => {
                same_prefix(own.to_bits(), other.to_bits(), self.prefix, 128)
            }
            _ => false,
        }
    }
}

fn same_prefix(own: u128, other: u128, prefix: u8, width: u32) -> bool {
    let ignored = width - u32::from(prefix);
    own.checked_shr(ignored).unwrap_or(0) == other.checked_shr(ignored).unwrap_or(0)
}

/// An entry of [`TrustedProxies`] that is neither an IP address, a network nor `*`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the trusted proxy `{entry}` is not an IP address, a network such as `10.0.0.0/8`, or `*`")]
pub struct InvalidProxy {
    entry: String,
}

impl InvalidProxy {
    /// The entry as given.
    #[must_use]
    pub fn entry(&self) -> &str {
        &self.entry
    }
}

impl TrustedProxies {
    /// Trusts these addresses and networks, such as `127.0.0.1`, `::1` or `10.0.0.0/8`; `*` among them trusts any peer with an address.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidProxy`] for an entry that is neither, such as a host name.
    pub fn new<Entry: AsRef<str>>(
        entries: impl IntoIterator<Item = Entry>,
    ) -> Result<Self, InvalidProxy> {
        let mut proxies = Self::default();
        for entry in entries {
            let entry = entry.as_ref().trim();
            if entry == "*" {
                proxies.any = true;
                continue;
            }
            let network = Network::parse(entry).ok_or_else(|| InvalidProxy {
                entry: entry.to_owned(),
            })?;
            proxies.networks.push(network);
        }
        Ok(proxies)
    }

    /// Trusts any peer with an address, for a server only a proxy can reach.
    ///
    /// It doesn't trust the peer of a Unix socket, which `with_unix_socket` does, so trusting
    /// every address doesn't make the server believe the headers of a local user who can reach
    /// the socket.
    #[must_use]
    pub fn any() -> Self {
        Self {
            any: true,
            ..Self::default()
        }
    }

    /// Also trusts whatever connects through the server's Unix socket, for a proxy on the same machine such as nginx.
    ///
    /// The socket's file permissions decide who can connect, so trust it only when they let
    /// no one but the proxy in. Only a server from
    /// [`Server::bind_unix`](crate::Server::bind_unix) or
    /// [`Server::from_std_unix`](crate::Server::from_std_unix) has such peers, and serving on
    /// a TCP address with it fails with
    /// [`ServerError::UnixSocketTrustedOnTcp`](crate::ServerError::UnixSocketTrustedOnTcp).
    /// On a Unix socket the server needs it whenever it trusts any proxy, or serving fails with
    /// [`ServerError::UnixSocketNotTrusted`](crate::ServerError::UnixSocketNotTrusted); the
    /// addresses beside it still tell which entries of `X-Forwarded-For` trusted proxies wrote.
    ///
    /// ```
    /// use thermite_core::TrustedProxies;
    ///
    /// let proxies = TrustedProxies::default().with_unix_socket();
    /// assert!(!proxies.trusts("127.0.0.1".parse()?));
    /// # Ok::<(), std::net::AddrParseError>(())
    /// ```
    #[cfg(unix)]
    #[must_use]
    pub fn with_unix_socket(mut self) -> Self {
        self.unix_socket = UnixSocketPeers::Trusted;
        self
    }

    /// Whether a request from `address` is believed.
    #[must_use]
    pub fn trusts(&self, address: IpAddr) -> bool {
        // a dual-stack socket reports an IPv4 peer as ::ffff:a.b.c.d
        let address = address.to_canonical();
        self.any
            || self
                .networks
                .iter()
                .any(|network| network.contains(address))
    }

    // whether any peer with an address is trusted, which a server on a Unix socket never has
    #[cfg(unix)]
    pub(crate) fn names_addresses(&self) -> bool {
        self.any || !self.networks.is_empty()
    }

    #[cfg(unix)]
    pub(crate) fn trusts_unix_socket(&self) -> bool {
        self.unix_socket == UnixSocketPeers::Trusted
    }

    // whether any peer at all is trusted, an address or a Unix socket's
    pub(crate) fn trusts_any_peer(&self) -> bool {
        #[cfg(unix)]
        if self.trusts_unix_socket() {
            return true;
        }
        self.any || !self.networks.is_empty()
    }

    pub(crate) fn trusts_peer(&self, peer: Peer) -> bool {
        match peer {
            Peer::Address(address) => self.trusts(address.ip()),
            #[cfg(unix)]
            Peer::UnixSocket => self.trusts_unix_socket(),
        }
    }

    // the client and scheme the headers name, for a peer the server trusts
    pub(crate) fn apply(&self, connection: &mut Connection, headers: &HeaderMap) {
        if !self.trusts_peer(connection.client) {
            return;
        }
        // the last of several counts, and only when it is one of the four schemes known
        if let Some(proto) = headers.get_all(X_FORWARDED_PROTO).iter().next_back() {
            match proto.to_str().map(str::trim) {
                Ok("https" | "wss") => connection.scheme = Scheme::Https,
                Ok("http" | "ws") => connection.scheme = Scheme::Http,
                _ => {}
            }
        }
        let forwarded: Vec<&str> = headers
            .get_all(X_FORWARDED_FOR)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .collect();
        if let Some(client) = self.forwarded_client(&forwarded) {
            connection.client = Peer::Address(client);
        }
    }

    // each proxy appends the address it heard from, so the client is the last entry no trusted proxy wrote
    fn forwarded_client(&self, forwarded: &[&str]) -> Option<SocketAddr> {
        let leftmost = forwarded.first()?;
        if self.any {
            return parse_host_port(leftmost);
        }
        for entry in forwarded.iter().rev() {
            match parse_host_port(entry) {
                Some(address) if self.trusts(address.ip()) => {}
                // an entry that is no address, such as `unknown`, names no client to report
                untrusted => return untrusted,
            }
        }
        // every hop was trusted, so the client was a trusted proxy itself
        parse_host_port(leftmost)
    }
}

// a bare address, `a.b.c.d:port` or `[v6]:port`, the port 0 when absent
fn parse_host_port(entry: &str) -> Option<SocketAddr> {
    let (host, port) = if let Some(bracketed) = entry.strip_prefix('[') {
        let (host, rest) = bracketed.split_once(']')?;
        match rest.strip_prefix(':') {
            Some(port) => (host, port.parse().unwrap_or(0)),
            None if rest.is_empty() => (host, 0),
            None => return None,
        }
    } else if entry.matches(':').count() == 1 {
        let (host, port) = entry.split_once(':')?;
        (host, port.parse().ok()?)
    } else {
        (entry, 0)
    };
    host.parse::<IpAddr>()
        .ok()
        .map(|address| SocketAddr::new(address, port))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::HeaderValue;
    use proptest::prelude::*;

    use super::*;

    fn address(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn peer(text: &str) -> Peer {
        Peer::Address(address(text))
    }

    type Headers<'case> = &'case [(&'case HeaderName, &'case str)];

    fn forwarded(
        proxies: &TrustedProxies,
        peer: &str,
        headers: &[(&HeaderName, &str)],
    ) -> Connection {
        let mut connection = Connection::new(address(peer), address("127.0.0.1:8000"));
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        proxies.apply(&mut connection, &map);
        connection
    }

    fn loopback() -> TrustedProxies {
        TrustedProxies::new(["127.0.0.1"]).unwrap()
    }

    #[test]
    fn reads_bare_addresses_and_addresses_with_ports() {
        let proxies = TrustedProxies::new(["127.0.0.1", " ::1", "10.0.0.0/8", "fd00::/8"]).unwrap();

        for trusted in [
            "127.0.0.1",
            "::1",
            "10.200.0.1",
            "fd12::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(proxies.trusts(trusted.parse().unwrap()), "{trusted}");
        }
        for untrusted in ["127.0.0.2", "11.0.0.1", "fe80::1", "::ffff:11.0.0.1"] {
            assert!(!proxies.trusts(untrusted.parse().unwrap()), "{untrusted}");
        }
        assert!(TrustedProxies::any().trusts("8.8.8.8".parse().unwrap()));
        assert!(
            TrustedProxies::new(["*"])
                .unwrap()
                .trusts("::2".parse().unwrap())
        );
        assert!(
            TrustedProxies::new(["0.0.0.0/0"])
                .unwrap()
                .trusts("8.8.8.8".parse().unwrap())
        );
        assert!(!TrustedProxies::default().trusts("127.0.0.1".parse().unwrap()));
        let mapped = TrustedProxies::new(["::ffff:10.0.0.1", "::ffff:192.168.0.0/112"]).unwrap();
        for trusted in ["10.0.0.1", "::ffff:10.0.0.1", "192.168.7.7"] {
            assert!(mapped.trusts(trusted.parse().unwrap()), "{trusted}");
        }
        assert!(!mapped.trusts("192.169.0.1".parse().unwrap()));
        for invalid in ["proxy.local", "10.0.0.0/33", "::/129", "10.0.0.0/x", ""] {
            assert_eq!(
                TrustedProxies::new([invalid]).unwrap_err().entry(),
                invalid,
                "{invalid}"
            );
        }
        assert_eq!(
            TrustedProxies::new(["unix"]).unwrap_err().to_string(),
            "the trusted proxy `unix` is not an IP address, a network such as `10.0.0.0/8`, or `*`"
        );
    }

    #[test]
    fn takes_the_client_and_scheme_from_a_trusted_proxy() {
        let connection = forwarded(
            &loopback(),
            "127.0.0.1:1234",
            &[
                (&X_FORWARDED_FOR, "1.2.3.4, 127.0.0.1"),
                (&X_FORWARDED_PROTO, "https"),
            ],
        );

        assert_eq!(connection.client, peer("1.2.3.4:0"));
        assert_eq!(connection.scheme, Scheme::Https);
    }

    #[test]
    fn ignores_the_headers_of_an_untrusted_peer() {
        let connection = forwarded(
            &loopback(),
            "10.0.0.1:5",
            &[(&X_FORWARDED_FOR, "1.2.3.4"), (&X_FORWARDED_PROTO, "https")],
        );

        assert_eq!(connection.client, peer("10.0.0.1:5"));
        assert_eq!(connection.scheme, Scheme::Http);
    }

    #[test]
    fn reads_the_client_and_scheme_from_a_trusted_peers_headers() {
        let cases: [(Headers<'_>, &str, Scheme); 9] = [
            (
                &[(&X_FORWARDED_FOR, "1.2.3.4:99")],
                "1.2.3.4:99",
                Scheme::Http,
            ),
            (
                &[(&X_FORWARDED_PROTO, "HTTPS")],
                "127.0.0.1:1234",
                Scheme::Http,
            ),
            (
                &[(&X_FORWARDED_PROTO, " wss ")],
                "127.0.0.1:1234",
                Scheme::Https,
            ),
            (
                &[(&X_FORWARDED_PROTO, "https"), (&X_FORWARDED_PROTO, "http")],
                "127.0.0.1:1234",
                Scheme::Http,
            ),
            (&[(&X_FORWARDED_FOR, "")], "127.0.0.1:1234", Scheme::Http),
            (
                &[(&X_FORWARDED_FOR, "unknown")],
                "127.0.0.1:1234",
                Scheme::Http,
            ),
            (
                &[(&X_FORWARDED_FOR, "5.5.5.5"), (&X_FORWARDED_FOR, "6.6.6.6")],
                "6.6.6.6:0",
                Scheme::Http,
            ),
            (
                &[(&X_FORWARDED_FOR, "[::1]:5, 9.9.9.9")],
                "9.9.9.9:0",
                Scheme::Http,
            ),
            (
                &[(&X_FORWARDED_FOR, "9.9.9.9, [::2]:7")],
                "[::2]:7",
                Scheme::Http,
            ),
        ];

        for (headers, client, scheme) in cases {
            let connection = forwarded(&loopback(), "127.0.0.1:1234", headers);
            assert_eq!(connection.client, peer(client), "{headers:?}");
            assert_eq!(connection.scheme, scheme, "{headers:?}");
        }
    }

    #[test]
    fn walks_past_trusted_proxies_to_the_client() {
        let proxies = TrustedProxies::new(["10.0.0.0/8", "127.0.0.1"]).unwrap();
        let header = |value| forwarded(&proxies, "10.0.0.1:5", &[(&X_FORWARDED_FOR, value)]).client;

        assert_eq!(header("1.2.3.4, 10.2.2.2"), peer("1.2.3.4:0"));
        assert_eq!(header("10.1.1.1, 10.2.2.2"), peer("10.1.1.1:0"));
        assert_eq!(header("1.2.3.4, unknown, 10.2.2.2"), peer("10.0.0.1:5"));
        assert_eq!(
            forwarded(
                &TrustedProxies::any(),
                "10.0.0.1:5",
                &[(&X_FORWARDED_FOR, "1.2.3.4, 10.2.2.2")]
            )
            .client,
            peer("1.2.3.4:0")
        );
    }

    #[cfg(unix)]
    fn through_unix_socket(proxies: &TrustedProxies) -> Connection {
        let mut connection = Connection::unix_socket();
        let mut map = HeaderMap::new();
        map.insert(
            X_FORWARDED_FOR,
            HeaderValue::from_static("1.2.3.4, 10.2.2.2"),
        );
        map.insert(X_FORWARDED_PROTO, HeaderValue::from_static("https"));
        proxies.apply(&mut connection, &map);
        connection
    }

    #[cfg(unix)]
    #[test]
    fn believes_a_unix_socket_peer_only_when_told_to() {
        for untrusting in [
            TrustedProxies::default(),
            TrustedProxies::any(),
            TrustedProxies::new(["*", "0.0.0.0/0", "::/0"]).unwrap(),
        ] {
            let connection = through_unix_socket(&untrusting);
            assert_eq!(connection.client, Peer::UnixSocket, "{untrusting:?}");
            assert_eq!(connection.scheme, Scheme::Http, "{untrusting:?}");
        }

        let trusting = TrustedProxies::new(["10.0.0.0/8"])
            .unwrap()
            .with_unix_socket();
        let connection = through_unix_socket(&trusting);
        assert_eq!(connection.client, peer("1.2.3.4:0"));
        assert_eq!(connection.scheme, Scheme::Https);
        assert_eq!(
            through_unix_socket(&TrustedProxies::default().with_unix_socket()).client,
            peer("10.2.2.2:0")
        );
        assert_eq!(
            through_unix_socket(&TrustedProxies::any().with_unix_socket()).client,
            peer("1.2.3.4:0")
        );
    }

    #[test]
    fn parses_an_entry_with_or_without_its_port() {
        for (entry, expected) in [
            ("1.2.3.4", Some("1.2.3.4:0")),
            ("1.2.3.4:80", Some("1.2.3.4:80")),
            ("::1", Some("[::1]:0")),
            ("[::1]", Some("[::1]:0")),
            ("[::1]:8", Some("[::1]:8")),
            ("[::1]:x", Some("[::1]:0")),
            ("[::1", None),
            ("[::1]x", None),
            ("1.2.3.4:x", None),
            ("unknown", None),
        ] {
            assert_eq!(parse_host_port(entry), expected.map(address), "{entry}");
        }
    }

    proptest! {
        #[test]
        fn a_network_holds_exactly_the_addresses_sharing_its_prefix(
            own in any::<u32>(),
            other in any::<u32>(),
            prefix in 0_u8..=32,
        ) {
            let network = Network { address: IpAddr::from(own.to_be_bytes()), prefix };
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            prop_assert_eq!(
                network.contains(IpAddr::from(other.to_be_bytes())),
                own & mask == other & mask
            );
        }
    }
}
