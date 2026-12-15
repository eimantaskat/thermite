use std::hash::{BuildHasher, Hash, RandomState};
use std::net::{IpAddr, Ipv6Addr};

use http::HeaderValue;

use crate::connection::client_address;

/// Who a [`RateLimit`](crate::RateLimit) counts a request against: a client's address, an API key or a user.
///
/// Made from an address, text or bytes, or with [`client`](Self::client) from a request's
/// client address. Two keys made the same way from the same value are the same client; an
/// address and the same address written as text are not.
///
/// ```
/// use std::net::IpAddr;
///
/// use thermite_core::RateLimitKey;
///
/// let address: IpAddr = "203.0.113.7".parse()?;
/// assert_eq!(RateLimitKey::from(address), RateLimitKey::from(address));
/// assert_ne!(RateLimitKey::from(address), RateLimitKey::from("203.0.113.7"));
/// # Ok::<(), std::net::AddrParseError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RateLimitKey(Kind);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Address(IpAddr),
    Bytes(Box<[u8]>),
}

impl RateLimitKey {
    /// The key a limit uses unless given its own: the [client address](crate::client_address) of `request`, without its port.
    ///
    /// Behind a [trusted proxy](crate::TrustedProxies) it is the address the proxy names. An
    /// IPv6 address counts by its `/64` network, which one client is usually given whole, so it
    /// can't take a new address for every request. `None` when the request has no client
    /// address: one that came through a Unix socket with no proxy trusted there, or one no
    /// server received.
    ///
    /// ```
    /// use thermite_core::RateLimitKey;
    ///
    /// assert_eq!(RateLimitKey::client(&http::Request::new(())), None);
    /// ```
    #[must_use]
    pub fn client<Body>(request: &http::Request<Body>) -> Option<Self> {
        client_address(request).map(|address| match address.ip().to_canonical() {
            IpAddr::V6(address) => Self::from(IpAddr::V6(network_of(address))),
            address @ IpAddr::V4(_) => Self::from(address),
        })
    }
}

// the first 64 bits, the network a client is usually given whole
fn network_of(address: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from_bits(address.to_bits() & !u128::from(u64::MAX))
}

impl From<IpAddr> for RateLimitKey {
    fn from(address: IpAddr) -> Self {
        Self(Kind::Address(address))
    }
}

impl From<&str> for RateLimitKey {
    fn from(text: &str) -> Self {
        Self::from(text.as_bytes())
    }
}

impl From<String> for RateLimitKey {
    fn from(text: String) -> Self {
        Self::from(text.into_bytes())
    }
}

impl From<&[u8]> for RateLimitKey {
    fn from(bytes: &[u8]) -> Self {
        Self(Kind::Bytes(bytes.into()))
    }
}

impl From<Vec<u8>> for RateLimitKey {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Kind::Bytes(bytes.into_boxed_slice()))
    }
}

impl From<&HeaderValue> for RateLimitKey {
    fn from(value: &HeaderValue) -> Self {
        Self::from(value.as_bytes())
    }
}

// what the table keeps of a key: the same size for any key, and no one outside the process can make two keys collide
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Fingerprint(u128);

impl Fingerprint {
    #[cfg(test)]
    pub(super) fn from_raw(value: u128) -> Self {
        Self(value)
    }
}

// two hashes, each under its own random key, make a fingerprint of 128 bits
#[derive(Debug, Default)]
pub(super) struct Fingerprinter([RandomState; 2]);

impl Fingerprinter {
    pub(super) fn fingerprint(&self, key: &RateLimitKey) -> Fingerprint {
        let [first, second] = &self.0;
        Fingerprint(u128::from(first.hash_one(key)) << 64 | u128::from(second.hash_one(key)))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::net::SocketAddr;

    use super::*;
    use crate::connection::Connection;

    fn from_client(address: &str) -> Option<RateLimitKey> {
        let mut request = http::Request::new(());
        let client: SocketAddr = address.parse().unwrap();
        Connection::new(client, "127.0.0.1:80".parse().unwrap()).add_to(&mut request);
        RateLimitKey::client(&request)
    }

    fn address(text: &str) -> RateLimitKey {
        RateLimitKey::from(text.parse::<IpAddr>().unwrap())
    }

    #[test]
    fn an_ipv4_client_is_keyed_by_its_address_without_the_port() {
        assert_eq!(
            from_client("203.0.113.7:4000"),
            Some(address("203.0.113.7"))
        );
        assert_eq!(
            from_client("203.0.113.7:4000"),
            from_client("203.0.113.7:5000")
        );
        assert_ne!(
            from_client("203.0.113.7:4000"),
            from_client("203.0.113.8:4000")
        );
    }

    #[test]
    fn an_ipv6_client_is_keyed_by_its_64_bit_network() {
        let first = from_client("[2001:db8:1:2:aaaa::1]:4000");
        let same_network = from_client("[2001:db8:1:2:ffff:ffff:ffff:ffff]:4000");
        let next_network = from_client("[2001:db8:1:3::1]:4000");

        assert_eq!(first, Some(address("2001:db8:1:2::")));
        assert_eq!(first, same_network);
        assert_ne!(first, next_network);
    }

    #[test]
    fn an_ipv4_address_mapped_into_ipv6_is_keyed_as_ipv4() {
        assert_eq!(
            from_client("[::ffff:203.0.113.7]:4000"),
            Some(address("203.0.113.7"))
        );
    }

    #[test]
    fn text_bytes_and_header_values_with_the_same_bytes_are_one_key() {
        let header = HeaderValue::from_static("key-1");

        assert_eq!(RateLimitKey::from("key-1"), RateLimitKey::from(&header));
        assert_eq!(
            RateLimitKey::from(String::from("key-1")),
            RateLimitKey::from(b"key-1".to_vec())
        );
    }

    #[test]
    fn the_same_key_has_the_same_fingerprint_and_others_differ() {
        let fingerprinter = Fingerprinter::default();

        let first = fingerprinter.fingerprint(&RateLimitKey::from("a"));
        let again = fingerprinter.fingerprint(&RateLimitKey::from("a"));
        let other = fingerprinter.fingerprint(&RateLimitKey::from("b"));

        assert_eq!(first, again);
        assert_ne!(first, other);
    }
}
