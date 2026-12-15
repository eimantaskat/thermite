use std::error::Error;
use std::fmt;
use std::io;
use std::time::Duration;

/// Why the server could not start or serve.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// The address could not be bound, such as one already in use.
    #[error("could not bind to {address}")]
    Bind {
        /// The address as given.
        address: String,
        /// Why binding failed.
        source: io::Error,
    },
    /// A listener from [`Server::from_std`](super::Server::from_std) could not be used.
    #[error("could not serve on the given listener")]
    Listener(#[source] io::Error),
    /// The bound address could not be read.
    #[error("could not read the bound address")]
    LocalAddress(#[source] io::Error),
    /// The handler's [`startup`](crate::RequestHandler::startup) failed, so nothing was served.
    #[error("the app failed to start")]
    Startup(#[source] Box<dyn Error + Send + Sync>),
    /// The permissions given for a Unix socket have bits outside `0o777`, so no socket was made.
    #[cfg(unix)]
    #[error("the socket permissions {mode:#o} have bits outside 0o777")]
    SocketPermissions {
        /// The mode as given.
        mode: u32,
    },
    /// The trusted proxies name addresses, but the server listens on a Unix socket, whose peers have none, so nothing was served.
    ///
    /// `TrustedProxies::with_unix_socket` trusts the socket's peers; the addresses then still
    /// tell which entries of `X-Forwarded-For` were written by trusted proxies.
    #[cfg(unix)]
    #[error(
        "the trusted proxies name addresses, but a Unix socket's peers have none; TrustedProxies::with_unix_socket trusts them"
    )]
    UnixSocketNotTrusted,
    /// The trusted proxies trust a Unix socket's peers, but the server listens on a TCP address, so nothing was served.
    #[cfg(unix)]
    #[error(
        "the trusted proxies trust a Unix socket's peers, but the server listens on a TCP address"
    )]
    UnixSocketTrustedOnTcp,
    /// A timeout is zero where that would refuse every request, or longer than the server can wait, so nothing was served.
    #[error(
        "the {setting} of {timeout:?} is outside the range it takes, {shortest:?} to {longest:?}"
    )]
    TimeoutOutOfRange {
        /// The setting given the timeout.
        setting: ServerSetting,
        /// The timeout as given.
        timeout: Duration,
        /// The shortest the setting takes.
        shortest: Duration,
        /// The longest the setting takes.
        longest: Duration,
    },
    /// A limit is outside the range the server can hold to, so nothing was served.
    #[error("the {setting} of {limit} is outside the range it takes, {smallest} to {largest}")]
    LimitOutOfRange {
        /// The setting given the limit.
        setting: ServerSetting,
        /// The limit as given.
        limit: usize,
        /// The smallest the setting takes.
        smallest: usize,
        /// The largest the setting takes.
        largest: usize,
    },
    /// The header given for request IDs already means something to a client, a proxy or the server, such as `content-type` or `x-forwarded-for`.
    #[error(
        "the header {header} already means something to a client, a proxy or the server, so it cannot carry request IDs"
    )]
    RequestIdHeader {
        /// The header as given.
        header: http::HeaderName,
    },
    /// Request IDs trust incoming IDs, but the server trusts no proxy to send them, so nothing was served.
    #[error(
        "request IDs trust incoming IDs, but no proxy is trusted to send them; Server::with_trusted_proxies names one"
    )]
    IncomingRequestIdsUntrusted,
}

/// A setting of the [`Server`](super::Server), named by a [`ServerError`] that refuses its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ServerSetting {
    /// [`Server::with_connection_limit`](super::Server::with_connection_limit).
    ConnectionLimit,
    /// [`Server::with_head_size_limit`](super::Server::with_head_size_limit).
    HeadSizeLimit,
    /// [`Server::with_header_read_timeout`](super::Server::with_header_read_timeout).
    HeaderReadTimeout,
    /// [`Server::with_keep_alive_timeout`](super::Server::with_keep_alive_timeout).
    KeepAliveTimeout,
    /// [`Server::with_body_read_timeout`](super::Server::with_body_read_timeout).
    BodyReadTimeout,
    /// [`Server::with_request_timeout`](super::Server::with_request_timeout).
    RequestTimeout,
    /// [`Server::with_write_timeout`](super::Server::with_write_timeout).
    WriteTimeout,
    /// [`Server::with_background_task_limit`](super::Server::with_background_task_limit).
    BackgroundTaskLimit,
    /// [`Server::with_background_task_timeout`](super::Server::with_background_task_timeout).
    BackgroundTaskTimeout,
    /// [`Server::with_shutdown_timeout`](super::Server::with_shutdown_timeout).
    ShutdownTimeout,
    /// [`Server::with_linger_timeout`](super::Server::with_linger_timeout).
    LingerTimeout,
    /// [`Server::with_linger_limit`](super::Server::with_linger_limit).
    LingerLimit,
    /// [`RequestIds::with_max_incoming_length`](super::RequestIds::with_max_incoming_length).
    MaxIncomingRequestIdLength,
}

impl ServerSetting {
    /// The setting's name, such as `"header_read_timeout"`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionLimit => "connection_limit",
            Self::HeadSizeLimit => "head_size_limit",
            Self::HeaderReadTimeout => "header_read_timeout",
            Self::KeepAliveTimeout => "keep_alive_timeout",
            Self::BodyReadTimeout => "body_read_timeout",
            Self::RequestTimeout => "request_timeout",
            Self::WriteTimeout => "write_timeout",
            Self::BackgroundTaskLimit => "background_task_limit",
            Self::BackgroundTaskTimeout => "background_task_timeout",
            Self::ShutdownTimeout => "shutdown_timeout",
            Self::LingerTimeout => "linger_timeout",
            Self::LingerLimit => "linger_limit",
            Self::MaxIncomingRequestIdLength => "max_incoming_request_id_length",
        }
    }
}

impl fmt::Display for ServerSetting {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_each_setting_after_its_method() {
        let names = [
            ServerSetting::ConnectionLimit,
            ServerSetting::HeadSizeLimit,
            ServerSetting::HeaderReadTimeout,
            ServerSetting::KeepAliveTimeout,
            ServerSetting::BodyReadTimeout,
            ServerSetting::RequestTimeout,
            ServerSetting::WriteTimeout,
            ServerSetting::BackgroundTaskLimit,
            ServerSetting::BackgroundTaskTimeout,
            ServerSetting::ShutdownTimeout,
            ServerSetting::LingerTimeout,
            ServerSetting::LingerLimit,
            ServerSetting::MaxIncomingRequestIdLength,
        ]
        .map(|setting| setting.to_string());

        assert_eq!(
            names,
            [
                "connection_limit",
                "head_size_limit",
                "header_read_timeout",
                "keep_alive_timeout",
                "body_read_timeout",
                "request_timeout",
                "write_timeout",
                "background_task_limit",
                "background_task_timeout",
                "shutdown_timeout",
                "linger_timeout",
                "linger_limit",
                "max_incoming_request_id_length",
            ]
        );
    }
}
