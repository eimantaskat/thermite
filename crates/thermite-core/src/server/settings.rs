use std::time::Duration;

use tokio::sync::Semaphore;

use super::error::{ServerError, ServerSetting};
use super::idle::StreamTimeouts;
use super::linger::LingerLimits;

pub(super) const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_CONNECTION_LIMIT: usize = 10_000;
const DEFAULT_HEAD_SIZE_LIMIT: usize = 64 * 1024;
const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const DEFAULT_BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_BACKGROUND_TASK_LIMIT: usize = 16;
pub(super) const DEFAULT_BACKGROUND_TASK_TIMEOUT: Duration = Duration::from_mins(5);
const DEFAULT_LINGER_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_LINGER_LIMIT: usize = 1024 * 1024;
// hyper asserts its read buffer holds at least this much
pub(super) const SMALLEST_HEAD_SIZE_LIMIT: usize = 8 * 1024;
// a deadline is the current time plus the timeout, which overflows the clock far enough out
pub(super) const LONGEST_TIMEOUT: Duration = Duration::from_hours(365 * 24);
// a zero timeout passes before any request can arrive, so it would refuse them all
pub(super) const SHORTEST_REQUEST_TIMEOUT: Duration = Duration::from_nanos(1);

// what the server holds each request to
#[derive(Debug, Clone, Copy)]
pub(super) struct RequestLimits {
    pub(super) body: usize,
    pub(super) body_read_timeout: Option<Duration>,
    pub(super) request_timeout: Option<Duration>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Settings {
    pub(super) shutdown_timeout: Duration,
    pub(super) connection_limit: Option<usize>,
    pub(super) head_size_limit: usize,
    pub(super) stream: StreamTimeouts,
    pub(super) requests: RequestLimits,
    pub(super) background_tasks: BackgroundTaskLimits,
    pub(super) linger: LingerLimits,
}

// what each connection holds the background tasks of its responses to
#[derive(Debug, Clone, Copy)]
pub(super) struct BackgroundTaskLimits {
    pub(super) limit: Option<usize>,
    pub(super) timeout: Option<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            connection_limit: Some(DEFAULT_CONNECTION_LIMIT),
            head_size_limit: DEFAULT_HEAD_SIZE_LIMIT,
            stream: StreamTimeouts {
                header_read: Some(DEFAULT_HEADER_READ_TIMEOUT),
                keep_alive: Some(DEFAULT_KEEP_ALIVE_TIMEOUT),
                write: Some(DEFAULT_WRITE_TIMEOUT),
            },
            requests: RequestLimits {
                body: DEFAULT_BODY_LIMIT,
                body_read_timeout: Some(DEFAULT_BODY_READ_TIMEOUT),
                request_timeout: Some(DEFAULT_REQUEST_TIMEOUT),
            },
            background_tasks: BackgroundTaskLimits {
                limit: Some(DEFAULT_BACKGROUND_TASK_LIMIT),
                timeout: Some(DEFAULT_BACKGROUND_TASK_TIMEOUT),
            },
            linger: LingerLimits {
                timeout: Some(DEFAULT_LINGER_TIMEOUT),
                bytes: Some(DEFAULT_LINGER_LIMIT),
            },
        }
    }
}

impl Settings {
    pub(super) fn check(&self) -> Result<(), ServerError> {
        let limits = [
            (ServerSetting::ConnectionLimit, self.connection_limit),
            (
                ServerSetting::BackgroundTaskLimit,
                self.background_tasks.limit,
            ),
        ];
        for (setting, limit) in limits {
            if let Some(limit) = limit {
                check_limit(setting, limit, 1, Semaphore::MAX_PERMITS)?;
            }
        }
        if let Some(limit) = self.linger.bytes {
            check_limit(ServerSetting::LingerLimit, limit, 1, usize::MAX)?;
        }
        check_limit(
            ServerSetting::HeadSizeLimit,
            self.head_size_limit,
            SMALLEST_HEAD_SIZE_LIMIT,
            usize::MAX,
        )?;
        let timeouts = [
            (ServerSetting::HeaderReadTimeout, self.stream.header_read),
            (ServerSetting::KeepAliveTimeout, self.stream.keep_alive),
            (ServerSetting::WriteTimeout, self.stream.write),
            (
                ServerSetting::BodyReadTimeout,
                self.requests.body_read_timeout,
            ),
            (ServerSetting::RequestTimeout, self.requests.request_timeout),
            (
                ServerSetting::BackgroundTaskTimeout,
                self.background_tasks.timeout,
            ),
            (ServerSetting::LingerTimeout, self.linger.timeout),
        ];
        for (setting, timeout) in timeouts {
            if let Some(timeout) = timeout {
                check_timeout(setting, timeout, SHORTEST_REQUEST_TIMEOUT)?;
            }
        }
        // a shutdown that doesn't wait is one that drops what is left at once
        check_timeout(
            ServerSetting::ShutdownTimeout,
            self.shutdown_timeout,
            Duration::ZERO,
        )
    }
}

fn check_limit(
    setting: ServerSetting,
    limit: usize,
    smallest: usize,
    largest: usize,
) -> Result<(), ServerError> {
    if (smallest..=largest).contains(&limit) {
        Ok(())
    } else {
        Err(ServerError::LimitOutOfRange {
            setting,
            limit,
            smallest,
            largest,
        })
    }
}

pub(super) fn check_timeout(
    setting: ServerSetting,
    timeout: Duration,
    shortest: Duration,
) -> Result<(), ServerError> {
    if (shortest..=LONGEST_TIMEOUT).contains(&timeout) {
        Ok(())
    } else {
        Err(ServerError::TimeoutOutOfRange {
            setting,
            timeout,
            shortest,
            longest: LONGEST_TIMEOUT,
        })
    }
}
