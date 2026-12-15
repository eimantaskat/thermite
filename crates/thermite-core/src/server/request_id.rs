use std::fmt;
use std::sync::Arc;

use http::{HeaderMap, HeaderName, HeaderValue};
use tracing::Span;

use super::error::{ServerError, ServerSetting};
use super::settings::check_limit;
use crate::connection::TrustedProxies;

mod generator;
mod refused_headers;

use generator::Generator;

const DEFAULT_HEADER: HeaderName = HeaderName::from_static("x-request-id");
const DEFAULT_MAX_INCOMING_LENGTH: usize = 64;
// the ID goes into every log line of its request, so even a trusted one stays short
const LONGEST_INCOMING: usize = 256;
const SPAN_TARGET: &str = "thermite::request";

/// How the server gives each request an ID, which the request holds as a [`RequestId`] in its extensions, the response echoes in a header and the request's tracing span records.
///
/// Every ID is made by the server unless [`trust_incoming`](Self::trust_incoming) lets a
/// trusted proxy bring its own. A made ID is a keyed hash of a counter laid out as a version 4
/// UUID: unique with overwhelming probability, without showing how many requests came before,
/// and not secret.
///
/// ```
/// use thermite_core::{RequestIds, ServerError};
///
/// let ids = RequestIds::new().trust_incoming().with_max_incoming_length(36)?;
/// assert!(RequestIds::new().with_max_incoming_length(0).is_err());
/// # Ok::<(), ServerError>(())
/// ```
#[derive(Debug, Clone)]
pub struct RequestIds {
    header: HeaderName,
    incoming: Incoming,
    max_incoming_length: usize,
    generator: Arc<Generator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Incoming {
    Replaced,
    TrustedFromProxies,
}

impl RequestIds {
    /// IDs in the `x-request-id` header, every one made by the server.
    #[must_use]
    pub fn new() -> Self {
        Self {
            header: DEFAULT_HEADER,
            incoming: Incoming::Replaced,
            max_incoming_length: DEFAULT_MAX_INCOMING_LENGTH,
            generator: Arc::new(Generator::new()),
        }
    }

    /// The header the ID is read from and echoed in, `x-request-id` by default.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::RequestIdHeader`] for a header that already means something to
    /// a client, a proxy or the server: every header the `http` crate has a constant for, such
    /// as `content-type` or `authorization`, `forwarded`, `keep-alive`, `x-real-ip`, and any
    /// `x-forwarded-*`, `sec-*` or `proxy-*` header.
    pub fn with_header(mut self, header: HeaderName) -> Result<Self, ServerError> {
        if refused_headers::is_refused(&header) {
            return Err(ServerError::RequestIdHeader { header });
        }
        self.header = header;
        Ok(self)
    }

    /// Keeps the ID a request brings in the header when it comes from a [trusted proxy](TrustedProxies); off by default.
    ///
    /// Only an ID of 1 to [`max_incoming_length`](Self::with_max_incoming_length) bytes, each
    /// an ASCII letter, digit, `-`, `_` or `.`, sent once by a peer the server's trusted
    /// proxies name, is kept. Any other is replaced by a new one, so an ID never carries what
    /// could break a log line, and no client can choose the ID its requests are logged under.
    /// A server whose trusted proxies name no peer fails to serve with
    /// [`ServerError::IncomingRequestIdsUntrusted`].
    #[must_use]
    pub fn trust_incoming(mut self) -> Self {
        self.incoming = Incoming::TrustedFromProxies;
        self
    }

    /// The longest incoming ID kept, in bytes, 64 by default; a longer one is replaced.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::LimitOutOfRange`] for a length of 0 or past 256.
    pub fn with_max_incoming_length(mut self, bytes: usize) -> Result<Self, ServerError> {
        check_limit(
            ServerSetting::MaxIncomingRequestIdLength,
            bytes,
            1,
            LONGEST_INCOMING,
        )?;
        self.max_incoming_length = bytes;
        Ok(self)
    }

    // trusting incoming IDs with no proxy trusted to send them would keep none
    pub(super) fn check(&self, proxies: &TrustedProxies) -> Result<(), ServerError> {
        if self.incoming == Incoming::TrustedFromProxies && !proxies.trusts_any_peer() {
            return Err(ServerError::IncomingRequestIdsUntrusted);
        }
        Ok(())
    }

    // the request's ID, kept from its header or made, put in its extensions and in place of the header;
    // None only if a made ID could not be a header, which its hexadecimal digits always can
    pub(super) fn give<Body>(
        &self,
        request: &mut http::Request<Body>,
        from_trusted_proxy: bool,
    ) -> Option<GivenId> {
        let kept = self.kept_incoming(request.headers(), from_trusted_proxy);
        let replaced = kept.is_none()
            && self.incoming == Incoming::TrustedFromProxies
            && request.headers().contains_key(&self.header);
        let id = kept.or_else(|| RequestId::made(&self.generator.next()))?;
        request
            .headers_mut()
            .insert(self.header.clone(), id.header.clone());
        request.extensions_mut().insert(id.clone());
        Some(GivenId {
            header: self.header.clone(),
            id,
            replaced,
        })
    }

    fn kept_incoming(&self, headers: &HeaderMap, from_trusted_proxy: bool) -> Option<RequestId> {
        if self.incoming == Incoming::Replaced || !from_trusted_proxy {
            return None;
        }
        let mut values = headers.get_all(&self.header).iter();
        let first = values.next()?;
        if values.next().is_some() || !is_safe(first.as_bytes(), self.max_incoming_length) {
            return None;
        }
        RequestId::kept(first)
    }
}

impl Default for RequestIds {
    fn default() -> Self {
        Self::new()
    }
}

fn is_safe(id: &[u8], max_length: usize) -> bool {
    (1..=max_length).contains(&id.len())
        && id
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

// the ID a request was given, and the header the response echoes it in
pub(super) struct GivenId {
    header: HeaderName,
    id: RequestId,
    // an incoming ID was there but not kept
    replaced: bool,
}

impl GivenId {
    // what the request's logs are written inside, the access log included
    pub(super) fn span(&self) -> Span {
        let span = tracing::info_span!(target: SPAN_TARGET, "request", request_id = %self.id);
        if self.replaced {
            span.in_scope(|| {
                tracing::debug!(header = %self.header, "replacing an incoming request ID that did not come from a trusted proxy, is not short and plain, or was sent twice");
            });
        }
        span
    }

    pub(super) fn echo<Body>(&self, response: &mut http::Response<Body>) {
        response
            .headers_mut()
            .insert(self.header.clone(), self.id.header.clone());
    }
}

/// The ID the server gave a request, held in the request's extensions.
///
/// [`RequestIds`] tells how it is made.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestId {
    text: Arc<str>,
    header: HeaderValue,
}

impl RequestId {
    fn kept(value: &HeaderValue) -> Option<Self> {
        let text = value.to_str().ok()?;
        Some(Self {
            text: Arc::from(text),
            header: value.clone(),
        })
    }

    fn made(text: &str) -> Option<Self> {
        let header = HeaderValue::from_str(text).ok()?;
        Some(Self {
            text: Arc::from(text),
            header,
        })
    }

    /// The ID as text, such as `"5b2e9f3c-0d41-4e8a-9c07-1f6a3b8d2e45"`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl AsRef<str> for RequestId {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;
    use proptest::prelude::*;

    use super::generator::tests::is_uuid_v4;
    use super::*;

    fn request(values: &[&str]) -> http::Request<Bytes> {
        let mut request = http::Request::new(Bytes::new());
        for value in values {
            request
                .headers_mut()
                .append(DEFAULT_HEADER, HeaderValue::from_str(value).unwrap());
        }
        request
    }

    fn given(ids: &RequestIds, values: &[&str]) -> (RequestId, http::Request<Bytes>) {
        let mut request = request(values);
        let given = ids.give(&mut request, true).unwrap();
        (given.id, request)
    }

    fn trusting() -> RequestIds {
        RequestIds::new().trust_incoming()
    }

    #[test]
    fn copies_share_the_counter_so_their_ids_differ_too() {
        let ids = RequestIds::new();
        let copy = ids.clone();

        assert_ne!(given(&ids, &[]).0, given(&copy, &[]).0);
    }

    #[test]
    fn replaces_an_incoming_id_unless_trusted() {
        let (id, request) = given(&RequestIds::new(), &["abc"]);

        assert!(is_uuid_v4(id.as_str()));
        assert_eq!(request.headers()[DEFAULT_HEADER], id.as_str());
        assert_eq!(request.extensions().get::<RequestId>(), Some(&id));
    }

    #[test]
    fn replaces_an_incoming_id_from_a_peer_that_is_no_trusted_proxy() {
        let mut request = request(&["abc"]);

        let given = trusting().give(&mut request, false).unwrap();

        assert!(is_uuid_v4(given.id.as_str()));
        assert!(given.replaced);
    }

    #[test]
    fn keeps_a_trusted_incoming_id_up_to_the_length_and_replaces_one_past_it() {
        let ids = trusting().with_max_incoming_length(8).unwrap();

        assert_eq!(given(&ids, &["Ab-_.9xY"]).0.as_str(), "Ab-_.9xY");
        assert!(is_uuid_v4(given(&ids, &["Ab-_.9xYz"]).0.as_str()));
        assert_eq!(
            given(&trusting(), &[&"a".repeat(64)]).0.as_str(),
            "a".repeat(64)
        );
        assert!(is_uuid_v4(
            given(&trusting(), &[&"a".repeat(65)]).0.as_str()
        ));
    }

    #[test]
    fn replaces_a_trusted_incoming_id_that_is_empty_unsafe_or_sent_twice() {
        let ids = trusting();

        for values in [
            &[""][..],
            &["a b"],
            &["a=b"],
            &["a\"b"],
            &["a/b"],
            &["a;b"],
            &["abc", "abc"],
        ] {
            let (id, request) = given(&ids, values);
            assert!(is_uuid_v4(id.as_str()), "{values:?}");
            assert_eq!(request.headers().get_all(DEFAULT_HEADER).iter().count(), 1);
        }
        let mut latin1 = http::Request::new(Bytes::new());
        latin1
            .headers_mut()
            .insert(DEFAULT_HEADER, HeaderValue::from_bytes(b"caf\xe9").unwrap());
        assert!(is_uuid_v4(ids.give(&mut latin1, true).unwrap().id.as_str()));
    }

    #[test]
    fn takes_lengths_from_one_to_256() {
        assert!(RequestIds::new().with_max_incoming_length(1).is_ok());
        assert!(RequestIds::new().with_max_incoming_length(256).is_ok());
        for refused in [0, 257] {
            let error = RequestIds::new()
                .with_max_incoming_length(refused)
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    ServerError::LimitOutOfRange {
                        setting: ServerSetting::MaxIncomingRequestIdLength,
                        limit,
                        smallest: 1,
                        largest: 256,
                    } if limit == refused
                ),
                "{error:?}"
            );
        }
    }

    #[test]
    fn needs_a_trusted_proxy_to_trust_incoming_ids() {
        let proxies = TrustedProxies::new(["10.0.0.1"]).unwrap();

        assert!(trusting().check(&proxies).is_ok());
        assert!(RequestIds::new().check(&TrustedProxies::default()).is_ok());
        assert!(matches!(
            trusting().check(&TrustedProxies::default()),
            Err(ServerError::IncomingRequestIdsUntrusted)
        ));
    }

    #[test]
    fn reads_and_echoes_the_header_it_is_given() {
        let header = HeaderName::from_static("x-correlation-id");
        let ids = RequestIds::new()
            .with_header(header.clone())
            .unwrap()
            .trust_incoming();
        let mut request = http::Request::new(Bytes::new());
        request
            .headers_mut()
            .insert(header.clone(), HeaderValue::from_static("abc"));
        let mut response = http::Response::new(());
        response
            .headers_mut()
            .insert(header.clone(), HeaderValue::from_static("the app's own"));

        ids.give(&mut request, true).unwrap().echo(&mut response);

        assert_eq!(response.headers()[&header], "abc");
        assert_eq!(response.headers().get_all(&header).iter().count(), 1);
        assert!(!response.headers().contains_key(DEFAULT_HEADER));
    }

    #[test]
    fn refuses_a_header_that_already_means_something() {
        for name in [
            "content-type",
            "authorization",
            "sec-websocket-key",
            "x-forwarded-for",
            "te",
        ] {
            let header = HeaderName::from_static(name);
            let error = RequestIds::new().with_header(header.clone()).unwrap_err();
            assert!(
                matches!(&error, ServerError::RequestIdHeader { header: refused } if *refused == header),
                "{error:?}"
            );
        }
        assert!(
            RequestIds::new()
                .with_header(HeaderName::from_static("x-correlation-id"))
                .is_ok()
        );
    }

    #[test]
    fn shows_the_id_as_its_text() {
        let id = RequestId::made("abc").unwrap();

        assert_eq!(id.to_string(), "abc");
        assert_eq!(id.as_ref(), "abc");
        assert_eq!(RequestIds::default().header, DEFAULT_HEADER);
    }

    proptest! {
        #[test]
        fn keeps_exactly_the_short_and_plain_ids(id in "[ -~]{0,70}") {
            let plain = (1..=64).contains(&id.len())
                && id.chars().all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character));

            let (kept, _) = given(&trusting(), &[&id]);

            prop_assert_eq!(kept.as_str() == id, plain);
        }
    }
}
