use std::fmt;
use std::time::Duration;

const DEFAULT_MESSAGE_SIZE_LIMIT: usize = 1024 * 1024;
// uvicorn's ws_ping_interval and ws_ping_timeout
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(20);
const DEFAULT_PING_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_mins(5);
const DEFAULT_UNREAD_TIMEOUT: Duration = Duration::from_mins(5);
// a zero interval or timeout would fire before anything could happen
pub(crate) const SHORTEST_TIMEOUT: Duration = Duration::from_nanos(1);
// a deadline is the current time plus the timeout, which overflows the clock far enough out
pub(crate) const LONGEST_TIMEOUT: Duration = Duration::from_hours(365 * 24);

/// How large a message a WebSocket reads, how it checks that the client is still there, and how long the client may stay quiet.
///
/// The server sends a ping every [ping interval](Self::with_ping_interval); a client that
/// answers none within the [ping timeout](Self::with_ping_timeout), or does not take a message
/// the server sends within it, is dropped, and the handler reads 1006. A client that sends no
/// message for the [idle timeout](Self::with_idle_timeout) is closed with 1001, and one that
/// sends a message larger than the [size limit](Self::with_message_size_limit) with 1009.
/// While a message the server has read waits for the handler, the client is not timed; one
/// the handler leaves for the [unread timeout](Self::with_unread_timeout) closes the connection
/// with 1011.
///
/// A set records which limits were given: one left unset is the default where nothing else
/// sets it, and is taken from another set by [`or`](Self::or), as a route takes the limits it
/// leaves unset from the router's. `None` turns a timeout off.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::WebSocketLimits;
///
/// let limits = WebSocketLimits::default()
///     .with_message_size_limit(64 * 1024)
///     .with_idle_timeout(None);
/// assert_eq!(limits.message_size_limit(), 64 * 1024);
/// assert_eq!(limits.idle_timeout(), None);
/// assert_eq!(limits.ping_interval(), Some(Duration::from_secs(20)));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct WebSocketLimits {
    message_size: Option<usize>,
    ping_interval: Timeout,
    ping_timeout: Timeout,
    idle_timeout: Timeout,
    unread_timeout: Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Timeout {
    #[default]
    Unset,
    Set(Option<Duration>),
}

impl Timeout {
    const fn or(self, outer: Self) -> Self {
        match self {
            Self::Set(_) => self,
            Self::Unset => outer,
        }
    }

    const fn or_default(self, default: Duration) -> Option<Duration> {
        match self {
            Self::Set(timeout) => timeout,
            Self::Unset => Some(default),
        }
    }
}

impl WebSocketLimits {
    /// These limits, with each one left unset here taken from `outer`.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite_core::WebSocketLimits;
    ///
    /// let app = WebSocketLimits::default().with_idle_timeout(Duration::from_secs(60));
    /// let route = WebSocketLimits::default().with_message_size_limit(16 * 1024 * 1024);
    /// let merged = route.or(app);
    /// assert_eq!(merged.idle_timeout(), Some(Duration::from_secs(60)));
    /// assert_eq!(merged.message_size_limit(), 16 * 1024 * 1024);
    /// ```
    #[must_use]
    pub const fn or(self, outer: Self) -> Self {
        Self {
            message_size: match self.message_size {
                Some(bytes) => Some(bytes),
                None => outer.message_size,
            },
            ping_interval: self.ping_interval.or(outer.ping_interval),
            ping_timeout: self.ping_timeout.or(outer.ping_timeout),
            idle_timeout: self.idle_timeout.or(outer.idle_timeout),
            unread_timeout: self.unread_timeout.or(outer.unread_timeout),
        }
    }

    /// The largest message or frame read from the client, in bytes, 1 MiB by default; a larger one closes the connection with 1009.
    ///
    /// What the server sends is not held to it.
    #[must_use]
    pub const fn with_message_size_limit(mut self, bytes: usize) -> Self {
        self.message_size = Some(bytes);
        self
    }

    /// How often the server pings the client, 20 s by default, as uvicorn; `None` sends no pings.
    #[must_use]
    pub fn with_ping_interval(mut self, interval: impl Into<Option<Duration>>) -> Self {
        self.ping_interval = Timeout::Set(interval.into());
        self
    }

    /// How long the client may take to answer a ping or to take a message the server sends, 20 s by default, as uvicorn.
    ///
    /// Past it the connection is dropped without a close frame, since the client is taken to
    /// be gone, and the handler reads 1006. `None` waits as long as it takes.
    #[must_use]
    pub fn with_ping_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.ping_timeout = Timeout::Set(timeout.into());
        self
    }

    /// How long the client may go without sending a message, 5 minutes by default; past it the connection is closed with 1001.
    ///
    /// Pings and their answers don't count, nor what the server sends, so an app that only
    /// sends to a quiet client raises it or turns it off with `None`.
    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.idle_timeout = Timeout::Set(timeout.into());
        self
    }

    /// How long a message the server has read from the client may wait for the handler to take it, 5 minutes by default; past it the connection is closed with 1011.
    ///
    /// While it waits, nothing more is read and the client is neither pinged nor timed, so a
    /// handler that stopped receiving would otherwise hold the connection for good. `None` waits
    /// as long as the handler takes.
    #[must_use]
    pub fn with_unread_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.unread_timeout = Timeout::Set(timeout.into());
        self
    }

    /// The largest message or frame read from the client, in bytes.
    #[must_use]
    pub const fn message_size_limit(&self) -> usize {
        match self.message_size {
            Some(bytes) => bytes,
            None => DEFAULT_MESSAGE_SIZE_LIMIT,
        }
    }

    /// How often the server pings the client, or `None` for no pings.
    #[must_use]
    pub const fn ping_interval(&self) -> Option<Duration> {
        self.ping_interval.or_default(DEFAULT_PING_INTERVAL)
    }

    /// How long the client may take to answer a ping or take a message, or `None` for as long as it takes.
    #[must_use]
    pub const fn ping_timeout(&self) -> Option<Duration> {
        self.ping_timeout.or_default(DEFAULT_PING_TIMEOUT)
    }

    /// How long the client may go without sending a message, or `None` for as long as it likes.
    #[must_use]
    pub const fn idle_timeout(&self) -> Option<Duration> {
        self.idle_timeout.or_default(DEFAULT_IDLE_TIMEOUT)
    }

    /// How long a message read from the client may wait for the handler, or `None` for as long as it takes.
    #[must_use]
    pub const fn unread_timeout(&self) -> Option<Duration> {
        self.unread_timeout.or_default(DEFAULT_UNREAD_TIMEOUT)
    }

    // the first timeout outside the range a deadline can be set from
    pub(crate) fn out_of_range(&self) -> Option<(WebSocketSetting, Duration)> {
        [
            (WebSocketSetting::PingInterval, self.ping_interval()),
            (WebSocketSetting::PingTimeout, self.ping_timeout()),
            (WebSocketSetting::IdleTimeout, self.idle_timeout()),
            (WebSocketSetting::UnreadTimeout, self.unread_timeout()),
        ]
        .into_iter()
        .find_map(|(setting, timeout)| {
            let timeout = timeout?;
            (!(SHORTEST_TIMEOUT..=LONGEST_TIMEOUT).contains(&timeout)).then_some((setting, timeout))
        })
    }
}

/// A timeout of [`WebSocketLimits`], named by the [`RouteError`](crate::RouteError) that refuses its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WebSocketSetting {
    /// [`WebSocketLimits::with_ping_interval`].
    PingInterval,
    /// [`WebSocketLimits::with_ping_timeout`].
    PingTimeout,
    /// [`WebSocketLimits::with_idle_timeout`].
    IdleTimeout,
    /// [`WebSocketLimits::with_unread_timeout`].
    UnreadTimeout,
}

impl WebSocketSetting {
    /// The setting's name, such as `"ping_interval"`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PingInterval => "ping_interval",
            Self::PingTimeout => "ping_timeout",
            Self::IdleTimeout => "idle_timeout",
            Self::UnreadTimeout => "unread_timeout",
        }
    }
}

impl fmt::Display for WebSocketSetting {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_a_mebibyte_uvicorn_pings_and_five_quiet_or_unread_minutes() {
        let limits = WebSocketLimits::default();

        assert_eq!(limits.message_size_limit(), 1024 * 1024);
        assert_eq!(limits.ping_interval(), Some(Duration::from_secs(20)));
        assert_eq!(limits.ping_timeout(), Some(Duration::from_secs(20)));
        assert_eq!(limits.idle_timeout(), Some(Duration::from_secs(300)));
        assert_eq!(limits.unread_timeout(), Some(Duration::from_secs(300)));
    }

    #[test]
    fn each_setter_changes_only_its_own_limit() {
        let limits = WebSocketLimits::default()
            .with_message_size_limit(1)
            .with_ping_interval(Duration::from_secs(2))
            .with_ping_timeout(Duration::from_secs(3))
            .with_idle_timeout(Duration::from_secs(4))
            .with_unread_timeout(Duration::from_secs(5));

        assert_eq!(limits.message_size_limit(), 1);
        assert_eq!(limits.ping_interval(), Some(Duration::from_secs(2)));
        assert_eq!(limits.ping_timeout(), Some(Duration::from_secs(3)));
        assert_eq!(limits.idle_timeout(), Some(Duration::from_secs(4)));
        assert_eq!(limits.unread_timeout(), Some(Duration::from_secs(5)));
    }

    #[test]
    fn none_turns_a_timeout_off() {
        let limits = WebSocketLimits::default()
            .with_ping_interval(None)
            .with_ping_timeout(None)
            .with_idle_timeout(None)
            .with_unread_timeout(None);

        assert_eq!(limits.ping_interval(), None);
        assert_eq!(limits.ping_timeout(), None);
        assert_eq!(limits.idle_timeout(), None);
        assert_eq!(limits.unread_timeout(), None);
        assert_eq!(limits.out_of_range(), None);
    }

    #[test]
    fn takes_each_limit_left_unset_from_the_outer_set() {
        let outer = WebSocketLimits::default()
            .with_message_size_limit(10)
            .with_ping_interval(None)
            .with_idle_timeout(Duration::from_secs(1));
        let inner = WebSocketLimits::default()
            .with_idle_timeout(None)
            .with_ping_timeout(Duration::from_secs(2));

        let merged = inner.or(outer);

        assert_eq!(merged.message_size_limit(), 10);
        assert_eq!(merged.ping_interval(), None);
        assert_eq!(merged.ping_timeout(), Some(Duration::from_secs(2)));
        assert_eq!(merged.idle_timeout(), None);
        assert_eq!(WebSocketLimits::default().or(outer), outer);
        assert_eq!(outer.or(WebSocketLimits::default()), outer);
    }

    #[test]
    fn a_limit_set_to_its_default_is_kept_over_the_outer_set() {
        let outer = WebSocketLimits::default()
            .with_message_size_limit(10)
            .with_idle_timeout(None);
        let inner = WebSocketLimits::default()
            .with_message_size_limit(1024 * 1024)
            .with_idle_timeout(Duration::from_mins(5));

        let merged = inner.or(outer);

        assert_eq!(merged.message_size_limit(), 1024 * 1024);
        assert_eq!(merged.idle_timeout(), Some(Duration::from_mins(5)));
    }

    #[test]
    fn a_timeout_is_in_range_from_a_nanosecond_to_a_year() {
        let at = |timeout| WebSocketLimits::default().with_ping_interval(timeout);

        assert_eq!(at(SHORTEST_TIMEOUT).out_of_range(), None);
        assert_eq!(at(LONGEST_TIMEOUT).out_of_range(), None);
        assert_eq!(
            at(Duration::ZERO).out_of_range(),
            Some((WebSocketSetting::PingInterval, Duration::ZERO))
        );
        let past = LONGEST_TIMEOUT + Duration::from_nanos(1);
        assert_eq!(
            at(past).out_of_range(),
            Some((WebSocketSetting::PingInterval, past))
        );
    }

    #[test]
    fn names_the_first_timeout_out_of_range() {
        let limits = WebSocketLimits::default()
            .with_ping_timeout(Duration::ZERO)
            .with_idle_timeout(Duration::MAX);

        assert_eq!(
            limits.out_of_range(),
            Some((WebSocketSetting::PingTimeout, Duration::ZERO))
        );
        assert_eq!(
            WebSocketLimits::default()
                .with_idle_timeout(Duration::MAX)
                .out_of_range(),
            Some((WebSocketSetting::IdleTimeout, Duration::MAX))
        );
        assert_eq!(
            WebSocketLimits::default()
                .with_unread_timeout(Duration::ZERO)
                .out_of_range(),
            Some((WebSocketSetting::UnreadTimeout, Duration::ZERO))
        );
        assert_eq!(WebSocketSetting::IdleTimeout.to_string(), "idle_timeout");
        assert_eq!(WebSocketSetting::UnreadTimeout.as_str(), "unread_timeout");
        assert_eq!(WebSocketSetting::PingInterval.as_str(), "ping_interval");
    }
}
