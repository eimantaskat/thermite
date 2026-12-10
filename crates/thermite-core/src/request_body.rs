#[cfg(feature = "multipart")]
mod chunks;

use std::time::Duration;

#[cfg(feature = "multipart")]
use tokio::sync::oneshot;
#[cfg(feature = "multipart")]
use tokio::time::Instant;

#[cfg(feature = "multipart")]
pub(crate) use chunks::{BodyChunks, UnreadBody};

// the server's own body limit, which holds for a route without one when a middleware sent the request to another route than its path named
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServerBodyLimit(pub(crate) usize);

/// How a server reads the body of a request, as a [`RequestHandler`](crate::RequestHandler) asks for it from the request's head.
///
/// The default reads the whole body within the server's own limit and body read timeout before
/// the handler is called. A [`Router`](crate::Router) may also have a multipart form read as it arrives,
/// which only it can ask for: such a request reaches the middleware with an empty body.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::BodyReading;
///
/// let reading = BodyReading::default()
///     .with_limit(64 * 1024)
///     .with_read_timeout(Duration::from_secs(300));
/// assert_eq!(reading.limit(), Some(64 * 1024));
/// assert!(!reading.is_streamed());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BodyReading {
    limit: Option<usize>,
    read_timeout: ReadTimeout,
    delivery: Delivery,
}

// the server's own body read timeout unless the handler or route set one, which may be none
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum ReadTimeout {
    #[default]
    Server,
    Set(Option<Duration>),
}

// whether the handler is given the body read whole, or left to read it as it arrives
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Delivery {
    #[default]
    Whole,
    #[cfg(feature = "multipart")]
    Streamed,
}

impl BodyReading {
    /// The largest body in bytes for this request, in place of the server's own limit.
    #[must_use]
    pub const fn with_limit(mut self, bytes: usize) -> Self {
        self.limit = Some(bytes);
        self
    }

    /// The largest body in bytes for this request, or `None` to keep the server's own limit.
    #[must_use]
    pub const fn limit(&self) -> Option<usize> {
        self.limit
    }

    /// How long the client may take to send this request's body once its head is in, in place of the server's [body read timeout](crate::Server::with_body_read_timeout).
    ///
    /// `None` turns it off for this request. A [`Router`](crate::Router) gives the timeout of the
    /// route the request matches, which it keeps between a nanosecond and 365 days, as the
    /// server keeps its own. Only the router checks that range: the timeout a custom
    /// [`RequestHandler`](crate::RequestHandler) gives here is used as it is, so
    /// `Duration::ZERO` refuses nearly every body with 408.
    #[must_use]
    pub fn with_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.read_timeout = ReadTimeout::Set(timeout.into());
        self
    }

    pub(crate) const fn with_read_timeout_setting(mut self, timeout: ReadTimeout) -> Self {
        self.read_timeout = timeout;
        self
    }

    // the timeout the body is read within, given the server's own
    pub(crate) const fn read_timeout_or(&self, server: Option<Duration>) -> Option<Duration> {
        match self.read_timeout {
            ReadTimeout::Server => server,
            ReadTimeout::Set(timeout) => timeout,
        }
    }

    /// Whether the body is handed to the handler as it arrives instead of read whole first.
    #[must_use]
    pub const fn is_streamed(&self) -> bool {
        match self.delivery {
            Delivery::Whole => false,
            #[cfg(feature = "multipart")]
            Delivery::Streamed => true,
        }
    }

    #[cfg(feature = "multipart")]
    pub(crate) const fn streamed(mut self) -> Self {
        self.delivery = Delivery::Streamed;
        self
    }
}

// why a request's body was not read, or not kept, whether the server or the router read it
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BodyRefusal {
    #[error("the body is larger than its limit")]
    TooLarge,
    #[error("the body took longer than the body read timeout")]
    TimedOut,
    #[error("the body could not be read")]
    Unreadable,
    #[cfg(feature = "multipart")]
    #[error("the uploads kept on disk are at their limit")]
    DiskFull,
    #[cfg(feature = "multipart")]
    #[error("an upload could not be kept on disk")]
    DiskFailed,
}

// resolves once a body read as it arrives has ended, been dropped or run out of time
#[cfg(feature = "multipart")]
#[derive(Debug)]
pub(crate) struct BodyEnd {
    end: oneshot::Receiver<()>,
    deadline: Option<Instant>,
}

#[cfg(feature = "multipart")]
impl BodyEnd {
    const fn new(end: oneshot::Receiver<()>, deadline: Option<Instant>) -> Self {
        Self { end, deadline }
    }

    pub(crate) async fn wait(self) {
        // an error only says the sender is gone, which is the end too
        let ended = async {
            let _ = self.end.await;
        };
        match self.deadline {
            None => ended.await,
            Some(deadline) => {
                tokio::select! {
                    () = ended => {}
                    () = tokio::time::sleep_until(deadline) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_whole_body_within_the_servers_limit_by_default() {
        let reading = BodyReading::default();

        assert_eq!(reading.limit(), None);
        assert!(!reading.is_streamed());
        assert_eq!(reading.with_limit(4).limit(), Some(4));
        let server = Some(Duration::from_secs(30));
        assert_eq!(reading.read_timeout_or(server), server);
    }

    #[test]
    fn a_read_timeout_of_its_own_replaces_the_servers_even_when_none() {
        let server = Some(Duration::from_secs(30));
        let longer = BodyReading::default().with_read_timeout(Duration::from_secs(600));

        assert_eq!(
            longer.read_timeout_or(server),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            BodyReading::default()
                .with_read_timeout(None)
                .read_timeout_or(server),
            None
        );
    }
}
