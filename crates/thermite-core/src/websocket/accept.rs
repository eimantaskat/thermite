use http::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_PROTOCOL, UPGRADE};
use http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::handler::{Request, Response};
use crate::handshake::{InvalidHandshake, tokens, valid_key};

// the Sec-WebSocket-Accept a response accepting the handshake answers with
#[derive(Debug)]
pub(crate) struct AcceptKey(HeaderValue);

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

pub(crate) fn accepted(key: AcceptKey, subprotocol: Option<HeaderValue>) -> Response {
    let mut response = Response::default();
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(SEC_WEBSOCKET_ACCEPT, key.0);
    if let Some(subprotocol) = subprotocol {
        headers.insert(SEC_WEBSOCKET_PROTOCOL, subprotocol);
    }
    response
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::handshake::tests::{handshake, valid};

    #[test]
    fn accepts_the_key_with_the_answer_of_rfc_6455() {
        let key = check_handshake(&handshake(&valid())).unwrap();

        let response = accepted(key, Some(HeaderValue::from_static("chat")));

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
}
