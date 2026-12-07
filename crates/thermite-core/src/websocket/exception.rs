use super::socket::REASON_LIMIT;
use super::{CloseCode, WebSocketDisconnect};

/// A WebSocket handler's way to end its connection with a close code and reason, like Starlette's `WebSocketException`.
///
/// Returned as the `Err` of a handler after accepting, it closes the connection with its code
/// and reason; before accepting, it answers the handshake with an empty 403, as uvicorn answers
/// a close before accepting, and its reason is lost. A [`WebSocketDisconnect`] converts into
/// one, so `?` passes both on; the connection has already closed then, and nothing more is sent.
///
/// ```
/// use thermite_core::{CloseCode, WebSocketException};
///
/// let exception = WebSocketException::new(CloseCode::POLICY_VIOLATION).with_reason("no token");
/// assert_eq!(exception.code(), CloseCode::POLICY_VIOLATION);
/// assert_eq!(exception.reason(), "no token");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("closing the WebSocket with the code {code}")]
pub struct WebSocketException {
    code: CloseCode,
    reason: String,
}

impl WebSocketException {
    /// An exception closing with `code` and no reason.
    #[must_use]
    pub fn new(code: CloseCode) -> Self {
        Self {
            code,
            reason: String::new(),
        }
    }

    /// The exception with `reason`, cut to the 123 bytes a close frame holds, as [`close`](crate::WebSocketConnection::close) cuts it.
    #[must_use]
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        let mut reason = reason.into();
        reason.truncate(reason.floor_char_boundary(REASON_LIMIT));
        self.reason = reason;
        self
    }

    /// The code the connection closes with.
    #[must_use]
    pub fn code(&self) -> CloseCode {
        self.code
    }

    /// The reason sent with the code, empty when none was given.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl From<WebSocketDisconnect> for WebSocketException {
    fn from(disconnect: WebSocketDisconnect) -> Self {
        Self::new(disconnect.code()).with_reason(disconnect.reason())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_at_the_limit_is_kept_and_one_byte_more_is_cut() {
        let at_limit = "a".repeat(REASON_LIMIT);
        let past_limit = "a".repeat(REASON_LIMIT + 1);

        let kept = WebSocketException::new(CloseCode::NORMAL).with_reason(at_limit.clone());
        let cut = WebSocketException::new(CloseCode::NORMAL).with_reason(past_limit);

        assert_eq!(kept.reason(), at_limit);
        assert_eq!(cut.reason(), at_limit);
    }

    #[test]
    fn a_reason_is_cut_at_a_character_boundary() {
        let reason = format!("{}é", "a".repeat(REASON_LIMIT - 1));

        let exception = WebSocketException::new(CloseCode::NORMAL).with_reason(reason);

        assert_eq!(exception.reason(), "a".repeat(REASON_LIMIT - 1));
    }

    #[test]
    fn a_disconnect_becomes_an_exception_with_its_code_and_reason() {
        let disconnect = WebSocketDisconnect::new(CloseCode::GOING_AWAY, "bye");

        let exception = WebSocketException::from(disconnect);

        assert_eq!(
            (exception.code(), exception.reason()),
            (CloseCode::GOING_AWAY, "bye")
        );
        assert_eq!(
            exception.to_string(),
            "closing the WebSocket with the code 1001"
        );
    }
}
