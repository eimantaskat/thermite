mod accept;
mod connection;
mod driver;
mod exception;
mod halves;
mod limits;
mod origins;
mod session;
mod socket;

use std::fmt;

use bytes::Bytes;

pub(crate) use accept::{AcceptKey, check_handshake};
pub use accept::{InvalidAcceptHeader, WebSocketAccept};
pub(crate) use connection::Running;
pub(crate) use connection::{BoxedWebSocketHandler, open};
pub use connection::{WebSocket, WebSocketConnection, WebSocketHandler};
pub use exception::WebSocketException;
pub use halves::{WebSocketReceiver, WebSocketSender};
pub(crate) use limits::{LONGEST_TIMEOUT, SHORTEST_TIMEOUT};
pub use limits::{WebSocketLimits, WebSocketSetting};
pub use origins::{IntoWebSocketOrigins, InvalidOrigin, WebSocketOrigins};
pub(crate) use session::{Session, take_session};
#[cfg(feature = "test-client")]
pub(crate) use socket::{CLOSE_TIMEOUT, Socket};

/// A WebSocket message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Message {
    /// A text message.
    Text(String),
    /// A binary message.
    Binary(Bytes),
}

/// The code a WebSocket closes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CloseCode(u16);

impl CloseCode {
    /// 1000, a normal close.
    pub const NORMAL: Self = Self(1000);
    /// 1001, the other end is going away, such as a server stopping or a page left.
    pub const GOING_AWAY: Self = Self(1001);
    /// 1002, the other end broke the protocol.
    pub const PROTOCOL_ERROR: Self = Self(1002);
    /// 1003, a message of a kind that cannot be accepted, such as binary where text was expected.
    pub const UNSUPPORTED_DATA: Self = Self(1003);
    /// 1005, what a close frame without a code reads as; closing with it sends a frame without one.
    pub const NO_STATUS: Self = Self(1005);
    /// 1006, what a connection lost without a close frame reads as; closing with it sends none.
    pub const ABNORMAL: Self = Self(1006);
    /// 1007, a message whose data does not match its kind, such as text that is not UTF-8.
    pub const INVALID_DATA: Self = Self(1007);
    /// 1008, a message that breaks the app's policy.
    pub const POLICY_VIOLATION: Self = Self(1008);
    /// 1009, a message too big to handle.
    pub const MESSAGE_TOO_BIG: Self = Self(1009);
    /// 1011, the server hit an error, such as a panicking handler.
    pub const INTERNAL_ERROR: Self = Self(1011);
    /// 1012, the server is restarting, as a graceful shutdown closes WebSockets.
    pub const SERVICE_RESTART: Self = Self(1012);
    /// 1013, the server is overloaded, and the client should try again later.
    pub const TRY_AGAIN_LATER: Self = Self(1013);

    /// The code `code`, if a close frame may carry it: 1000 to 1003 and 1007 to 1013, or 3000 to 4999 for libraries and apps.
    #[must_use]
    pub fn new(code: u16) -> Option<Self> {
        matches!(code, 1000..=1003 | 1007..=1013 | 3000..=4999).then_some(Self(code))
    }

    /// The code as a number.
    #[must_use]
    pub fn as_u16(self) -> u16 {
        self.0
    }
}

impl fmt::Display for CloseCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// How a WebSocket closed, which every call on a closed connection answers, like Starlette's `WebSocketDisconnect`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the WebSocket closed with the code {code}")]
pub struct WebSocketDisconnect {
    code: CloseCode,
    reason: String,
}

impl WebSocketDisconnect {
    pub(crate) fn new(code: CloseCode, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    pub(crate) fn abnormal() -> Self {
        Self::new(CloseCode::ABNORMAL, "")
    }

    /// The code the connection closed with.
    #[must_use]
    pub fn code(&self) -> CloseCode {
        self.code
    }

    /// The reason given with the code, empty when none was.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_code_is_one_a_close_frame_may_carry() {
        let sendable = [1000, 1003, 1007, 1013, 3000, 4999];
        let refused = [0, 999, 1004, 1005, 1006, 1014, 1015, 2999, 5000];

        for code in sendable {
            assert_eq!(CloseCode::new(code).map(CloseCode::as_u16), Some(code));
        }
        for code in refused {
            assert_eq!(CloseCode::new(code), None, "{code}");
        }
    }

    #[test]
    fn a_disconnect_shows_its_code() {
        let disconnect = WebSocketDisconnect::new(CloseCode::GOING_AWAY, "bye");

        assert_eq!(
            disconnect.to_string(),
            "the WebSocket closed with the code 1001"
        );
        assert_eq!(disconnect.code(), CloseCode::GOING_AWAY);
        assert_eq!(disconnect.reason(), "bye");
    }
}
