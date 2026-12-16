use std::time::Duration;

use http::header::RETRY_AFTER;
use http::{HeaderValue, StatusCode};

use super::nanos;
use crate::http_error::HttpError;

const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// A request a [`RateLimit`](crate::RateLimit) refuses when [checked](crate::RateLimit::check) or [charged](crate::RateLimit::charge), with how long until it would be allowed.
///
/// It converts into the [`HttpError`] a limit given to a route answers: 429 for
/// [`Limited`](Self::Limited), 503 for [`Full`](Self::Full), each with `Retry-After` in whole
/// seconds, rounded up and at least 1. A handler returning `HttpError` can use `?` on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RateLimited {
    /// The key has used its burst; one more request is allowed after `retry_after`.
    #[error(
        "the rate limit's key has used its burst; one more request is allowed in {retry_after:?}"
    )]
    #[non_exhaustive]
    Limited {
        /// How long until one more request of the key is allowed.
        retry_after: Duration,
    },
    /// The key is new and the limit counts as many keys as it may; room may free up after `retry_after`.
    #[error(
        "the rate limit counts as many keys as it may, so a new key is refused; room may free up in {retry_after:?}"
    )]
    #[non_exhaustive]
    Full {
        /// How long until the limit looks for room again.
        retry_after: Duration,
    },
}

impl RateLimited {
    /// How long until the refused request would be allowed at the earliest.
    ///
    /// For [`Limited`](Self::Limited) a [check](crate::RateLimit::check) of the same key passes
    /// after it; for [`Full`](Self::Full) the limit looks for room again after it.
    #[must_use]
    pub fn retry_after(&self) -> Duration {
        match *self {
            Self::Limited { retry_after } | Self::Full { retry_after } => retry_after,
        }
    }
}

/// The answer a refused request gets wherever it was counted: 429 or 503, with `Retry-After`
/// in whole seconds, rounded up and at least 1.
impl From<RateLimited> for HttpError {
    fn from(refused: RateLimited) -> Self {
        let (status, detail) = match refused {
            RateLimited::Limited { .. } => (StatusCode::TOO_MANY_REQUESTS, "Too Many Requests"),
            RateLimited::Full { .. } => (StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable"),
        };
        let seconds = nanos(refused.retry_after())
            .div_ceil(NANOS_PER_SECOND)
            .max(1);
        HttpError::new(status, detail).with_header(RETRY_AFTER, HeaderValue::from(seconds))
    }
}
