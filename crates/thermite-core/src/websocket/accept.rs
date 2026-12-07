use http::header::{
    CONNECTION, CONTENT_LENGTH, DATE, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_PROTOCOL, TE, TRAILER,
    TRANSFER_ENCODING, UPGRADE,
};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::handler::{Request, Response};
use crate::handshake::{InvalidHandshake, tokens, valid_key};

// the Sec-WebSocket-Accept a response accepting the handshake answers with
#[derive(Debug)]
pub(crate) struct AcceptKey(HeaderValue);

// headers of the handshake itself or of the connection it upgrades, besides every Sec-WebSocket-*
const OWNED_BY_THE_HANDSHAKE: [&str; 2] = ["keep-alive", "proxy-connection"];

/// How a handler accepts a WebSocket: the subprotocol it picks and the headers its 101 sends, like the arguments of Starlette's `accept`.
///
/// ```
/// use http::HeaderValue;
/// use http::header::SET_COOKIE;
/// use thermite_core::{InvalidAcceptHeader, WebSocketAccept};
///
/// # fn main() -> Result<(), InvalidAcceptHeader> {
/// let accept = WebSocketAccept::new()
///     .with_subprotocol(HeaderValue::from_static("chat"))?
///     .with_header(SET_COOKIE, HeaderValue::from_static("seen=1; Secure; HttpOnly"))?;
/// assert_eq!(accept.headers()[SET_COOKIE], "seen=1; Secure; HttpOnly");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Default)]
pub struct WebSocketAccept {
    subprotocol: Option<HeaderValue>,
    headers: HeaderMap,
}

impl WebSocketAccept {
    /// Accepting without a subprotocol or headers of the app's own.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Accepts with `subprotocol` in `Sec-WebSocket-Protocol`.
    ///
    /// It must be one the client asked for: accepting with another is a mistake in the
    /// handler, which is logged and answered with 500, as a handler that neither accepts nor
    /// denies is.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidAcceptHeader::Subprotocol`] for a value that is not a single token,
    /// such as an empty one or a list like `chat, json`.
    pub fn with_subprotocol(
        mut self,
        subprotocol: HeaderValue,
    ) -> Result<Self, InvalidAcceptHeader> {
        if !is_token(subprotocol.as_bytes()) {
            return Err(InvalidAcceptHeader::Subprotocol(subprotocol));
        }
        self.subprotocol = Some(subprotocol);
        Ok(self)
    }

    /// Adds a header to the 101, after any of the same name, so two `Set-Cookie` headers both go out.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidAcceptHeader::Header`] for a header the handshake or the server sets
    /// itself or that would break the connection it upgrades: any `Sec-WebSocket-*`, where the
    /// subprotocol is set by [`with_subprotocol`](Self::with_subprotocol), and `Connection`,
    /// `Upgrade`, `Content-Length`, `Transfer-Encoding`, `Keep-Alive`, `Proxy-Connection`,
    /// `TE`, `Trailer` and `Date`.
    pub fn with_header(
        mut self,
        name: HeaderName,
        value: HeaderValue,
    ) -> Result<Self, InvalidAcceptHeader> {
        if owned_by_the_handshake(&name) {
            return Err(InvalidAcceptHeader::Header(name));
        }
        self.headers.append(name, value);
        Ok(self)
    }

    /// The subprotocol accepted, if any.
    #[must_use]
    pub fn subprotocol(&self) -> Option<&HeaderValue> {
        self.subprotocol.as_ref()
    }

    /// The headers the app adds to the 101.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }
}

fn owned_by_the_handshake(name: &HeaderName) -> bool {
    [
        CONNECTION,
        UPGRADE,
        CONTENT_LENGTH,
        TRANSFER_ENCODING,
        TE,
        TRAILER,
        DATE,
    ]
    .contains(name)
        || OWNED_BY_THE_HANDSHAKE.contains(&name.as_str())
        || name.as_str().starts_with("sec-websocket-")
}

// a token of RFC 9110, which a subprotocol is
fn is_token(value: &[u8]) -> bool {
    !value.is_empty()
        && value
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(byte))
}

/// What a [`WebSocketAccept`] refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidAcceptHeader {
    /// A header the handshake or the server sets itself, or that would break the connection.
    #[error("the header `{0}` belongs to the WebSocket handshake, so a handler cannot add it")]
    Header(HeaderName),
    /// A subprotocol that is not a single token, such as an empty one or a list.
    #[error("a subprotocol is a single token, without commas or spaces, not {0:?}")]
    Subprotocol(HeaderValue),
}

pub(crate) fn check_handshake(request: &Request) -> Result<AcceptKey, InvalidHandshake> {
    let key = valid_key(request)?;
    // base64 is always a valid header value
    HeaderValue::from_str(&derive_accept_key(key.as_bytes()))
        .map(AcceptKey)
        .map_err(|_| InvalidHandshake::Key)
}

pub(crate) fn requested_subprotocols(request: &Request) -> Vec<String> {
    tokens(request.headers(), &SEC_WEBSOCKET_PROTOCOL)
        .map(str::to_owned)
        .collect()
}

pub(crate) fn accepted(key: AcceptKey, accept: WebSocketAccept) -> Response {
    let mut response = Response::default();
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    *headers = accept.headers;
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(SEC_WEBSOCKET_ACCEPT, key.0);
    if let Some(subprotocol) = accept.subprotocol {
        headers.insert(SEC_WEBSOCKET_PROTOCOL, subprotocol);
    }
    response
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::handshake::tests::{handshake, valid};
    use http::header::SET_COOKIE;

    #[test]
    fn accepts_the_key_with_the_answer_of_rfc_6455() {
        let key = check_handshake(&handshake(&valid())).unwrap();

        let accept = WebSocketAccept::new()
            .with_subprotocol(HeaderValue::from_static("chat"))
            .unwrap();

        let response = accepted(key, accept);

        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        let headers = response.headers();
        assert_eq!(
            headers[SEC_WEBSOCKET_ACCEPT],
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(headers[UPGRADE], "websocket");
        assert_eq!(headers[CONNECTION], "Upgrade");
        assert_eq!(headers[SEC_WEBSOCKET_PROTOCOL], "chat");
    }

    #[test]
    fn refuses_an_invalid_handshake_before_answering_its_key() {
        let mut request = handshake(&valid());
        request
            .headers_mut()
            .remove(http::header::SEC_WEBSOCKET_KEY);

        assert_eq!(
            check_handshake(&request).unwrap_err(),
            InvalidHandshake::Key
        );
    }

    #[test]
    fn reads_every_requested_subprotocol() {
        let request = handshake(&[
            ("sec-websocket-protocol", "graphql-ws, chat"),
            ("sec-websocket-protocol", " json ,"),
        ]);

        assert_eq!(
            requested_subprotocols(&request),
            ["graphql-ws", "chat", "json"]
        );
    }

    #[test]
    fn the_101_sends_the_apps_headers_beside_its_own() {
        let key = check_handshake(&handshake(&valid())).unwrap();
        let accept = WebSocketAccept::new()
            .with_header(SET_COOKIE, HeaderValue::from_static("a=1"))
            .unwrap()
            .with_header(SET_COOKIE, HeaderValue::from_static("b=2"))
            .unwrap();

        let response = accepted(key, accept);

        let cookies: Vec<_> = response.headers().get_all(SET_COOKIE).iter().collect();
        assert_eq!(cookies, ["a=1", "b=2"]);
        assert_eq!(response.headers()[UPGRADE], "websocket");
        assert!(!response.headers().contains_key(SEC_WEBSOCKET_PROTOCOL));
    }

    #[test]
    fn refuses_the_headers_the_handshake_owns() {
        let refused = [
            "sec-websocket-protocol",
            "sec-websocket-extensions",
            "sec-websocket-accept",
            "sec-websocket-version",
            "sec-websocket-key",
            "Connection",
            "upgrade",
            "content-length",
            "transfer-encoding",
            "keep-alive",
            "proxy-connection",
            "te",
            "trailer",
            "date",
        ];

        for name in refused {
            let name = HeaderName::try_from(name).unwrap();
            let error = WebSocketAccept::new()
                .with_header(name.clone(), HeaderValue::from_static("x"))
                .unwrap_err();
            assert_eq!(error, InvalidAcceptHeader::Header(name));
        }
        let error = WebSocketAccept::new()
            .with_header(CONNECTION, HeaderValue::from_static("close"))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the header `connection` belongs to the WebSocket handshake, so a handler cannot add it"
        );
    }

    #[test]
    fn takes_headers_near_the_ones_it_refuses() {
        let accepted = [
            "sec-websocket",
            "x-sec-websocket-protocol",
            "upgrade-insecure-requests",
        ];

        for name in accepted {
            let accept = WebSocketAccept::new()
                .with_header(
                    HeaderName::try_from(name).unwrap(),
                    HeaderValue::from_static("1"),
                )
                .unwrap();
            assert_eq!(accept.headers()[name], "1");
        }
        assert_eq!(WebSocketAccept::new().subprotocol(), None);
    }

    #[test]
    fn a_subprotocol_is_a_single_token() {
        let refused = [
            "",
            "chat, json",
            "chat json",
            "chat,",
            "\"chat\"",
            "chat;v=1",
        ];

        for subprotocol in refused {
            let value = HeaderValue::from_str(subprotocol).unwrap();
            let error = WebSocketAccept::new()
                .with_subprotocol(value.clone())
                .unwrap_err();
            assert_eq!(error, InvalidAcceptHeader::Subprotocol(value));
        }
        let accept = WebSocketAccept::new()
            .with_subprotocol(HeaderValue::from_static("graphql-transport-ws.v2_~!"))
            .unwrap();
        assert_eq!(
            accept.subprotocol().map(HeaderValue::as_bytes),
            Some(&b"graphql-transport-ws.v2_~!"[..])
        );
        assert_eq!(
            InvalidAcceptHeader::Subprotocol(HeaderValue::from_static("a b")).to_string(),
            "a subprotocol is a single token, without commas or spaces, not \"a b\""
        );
    }
}
