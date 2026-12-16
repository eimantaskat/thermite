mod gcra;
mod key;
mod refused;
mod table;

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::handler::{Request, Response};
use crate::http_error::HttpError;
use crate::middleware::{Middleware, Next};
use crate::response::internal_server_error;
use crate::timeout_range::LONGEST_TIMEOUT;
use gcra::Quota;
use key::{Fingerprint, Fingerprinter};
use table::{Outcome, Table};

pub use key::RateLimitKey;
pub use refused::RateLimited;

const DEFAULT_MAX_CLIENTS: usize = 100_000;

type KeyFunction = Arc<dyn Fn(&Request) -> Option<RateLimitKey> + Send + Sync>;

/// Limits how many requests each client sends, counted in memory, answering 429 with `Retry-After` past the limit.
///
/// Built with [`RateLimit::builder`]: `count` requests per `period`, and up to a
/// [burst](RateLimitBuilder::burst) of them at once. Added as a [`Middleware`] it counts every
/// request of the app, WebSocket handshakes and 404s included; given to a route with
/// [`RouteDescription::with_rate_limit`](crate::RouteDescription::with_rate_limit) it counts
/// that route's requests once their route is known. A handler can also
/// [`check`](Self::check), [`charge`](Self::charge) and [`refund`](Charge::refund) a key of its
/// own, such as an account for failed logins, with a limit kept in the app's state and given to
/// no route.
///
/// A client is the [address](RateLimitKey::client) a request came from, unless the limit is
/// given its own [key](RateLimitBuilder::key). Clones share one count, so a limit given to
/// several routes counts their requests together. Each process counts on its own: several
/// instances of an app behind one load balancer each let the full rate through.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::RateLimit;
///
/// // 100 requests a minute, of which 20 may come at once
/// let limit = RateLimit::builder(100, Duration::from_secs(60)).burst(20).build()?;
/// # Ok::<(), thermite_core::InvalidRateLimit>(())
/// ```
#[derive(Clone)]
pub struct RateLimit(Arc<Shared>);

struct Shared {
    settings: Settings,
    quota: Quota,
    key: Option<KeyFunction>,
    fingerprinter: Fingerprinter,
    started: Instant,
    table: Mutex<Table>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Settings {
    count: u32,
    period: Duration,
    burst: Option<u32>,
    max_clients: Option<usize>,
}

/// The settings of a [`RateLimit`], checked by [`build`](Self::build); made with [`RateLimit::builder`].
#[derive(Clone)]
#[must_use]
pub struct RateLimitBuilder {
    settings: Settings,
    key: Option<KeyFunction>,
}

/// A [`RateLimit`] that [`RateLimitBuilder::build`] refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidRateLimit {
    /// The count of requests is zero, which would refuse every request.
    #[error("a rate limit allows at least one request per period")]
    ZeroCount,
    /// The period is zero or longer than 365 days.
    #[error("a rate limit's period must be longer than zero and at most 365 days, not {period:?}")]
    PeriodOutOfRange {
        /// The period as given.
        period: Duration,
    },
    /// The period is shorter than a nanosecond for each request.
    #[error(
        "a rate limit of {count} requests per {period:?} gives each request less than a nanosecond"
    )]
    IntervalTooShort {
        /// The count as given.
        count: u32,
        /// The period as given.
        period: Duration,
    },
    /// The burst is zero, which would refuse every request.
    #[error("a rate limit's burst is at least one request")]
    ZeroBurst,
    /// The burst takes longer than 365 days to earn back, which a client's count would have to remember.
    #[error(
        "a burst of {burst} requests takes {window:?} to earn back at this rate, longer than 365 days"
    )]
    BurstTooLong {
        /// The burst as given.
        burst: u32,
        /// How long the burst takes to earn back.
        window: Duration,
    },
    /// The most clients counted at once is zero, which would refuse every request.
    #[error("a rate limit counts at least one client; None turns the cap off")]
    ZeroMaxClients,
}

impl RateLimit {
    /// The builder of a limit of `count` requests per `period` for each client.
    ///
    /// The burst is `count` unless [set](RateLimitBuilder::burst), and at most 100 000
    /// clients are [counted at once](RateLimitBuilder::max_clients).
    pub fn builder(count: u32, period: Duration) -> RateLimitBuilder {
        RateLimitBuilder {
            settings: Settings {
                count,
                period,
                burst: None,
                max_clients: Some(DEFAULT_MAX_CLIENTS),
            },
            key: None,
        }
    }

    // counts the request; None lets it through, else a 429 past the limit, a 503 for a new client of a full table, a 500 for no key
    pub(crate) fn refusal(&self, request: &Request) -> Option<Response> {
        let shared = &*self.0;
        let key = match &shared.key {
            Some(key) => key(request),
            None => RateLimitKey::client(request),
        };
        let Some(key) = key else {
            if shared.key.is_some() {
                tracing::error!(
                    "the rate limit's key function gave no key for a request, so it is refused"
                );
            } else {
                tracing::error!(
                    "the rate limit found no client address for a request, so it is refused: it came through a Unix socket with no proxy trusted there"
                );
            }
            return Some(internal_server_error());
        };
        self.charge(&key)
            .err()
            .map(|refused| HttpError::from(refused).into_response())
    }

    /// Whether one more request counted against `key` would be allowed now, counting nothing.
    ///
    /// A key the limit isn't counting is allowed, unless the limit counts as many keys as
    /// [it may](RateLimitBuilder::max_clients): a new key would then find no room, so it gets
    /// [`RateLimited::Full`], as [`charge`](Self::charge) would answer. Checking never adds a key
    /// to the count.
    ///
    /// A check and a later charge are two steps: requests checked at the same time all pass
    /// before any of them is charged. Where that matters, [charge](Self::charge) first and
    /// [refund](Charge::refund) the charge once the request turns out not to count.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimited::Limited`] when `key` has used its burst, and
    /// [`RateLimited::Full`] for a new key while the limit has no room for one.
    pub fn check(&self, key: &RateLimitKey) -> Result<(), RateLimited> {
        let fingerprint = self.0.fingerprinter.fingerprint(key);
        self.0.step(fingerprint, Table::check).map(|_| ())
    }

    /// Counts one request against `key`, as the limit does for each request it is given as a middleware or for a route.
    ///
    /// A handler calls it with a key of its own, such as an account name, so that only what it
    /// chooses counts, such as a failed login. A refused charge counts nothing. The limit's
    /// own [key function](RateLimitBuilder::key) isn't used: the count is kept under `key`.
    /// The [`Charge`] it returns can be [refunded](Charge::refund) once the request turns out
    /// not to count; dropping it keeps the request counted.
    ///
    /// The limit measures time with tokio's clock, so a test can drive it with
    /// `tokio::time::pause` and `tokio::time::advance`, given a limit built inside that test's
    /// runtime.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite_core::{HttpError, RateLimit, RateLimitKey};
    ///
    /// let failed_logins = RateLimit::builder(5, Duration::from_mins(15)).build()?;
    /// let account = RateLimitKey::from("ada@example.com");
    ///
    /// for _ in 0..5 {
    ///     failed_logins.charge(&account)?;
    /// }
    /// let refused = failed_logins.charge(&account).unwrap_err();
    /// // one failure is earned back every 3 minutes
    /// assert!(refused.retry_after() <= Duration::from_mins(3));
    /// let error = HttpError::from(refused);
    /// assert_eq!(error.status(), 429);
    /// assert_eq!(error.headers()["retry-after"], "180");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`RateLimited::Limited`] when `key` has used its burst, and
    /// [`RateLimited::Full`] for a new key while the limit has no room for one.
    pub fn charge(&self, key: &RateLimitKey) -> Result<Charge, RateLimited> {
        let fingerprint = self.0.fingerprinter.fingerprint(key);
        let counted_until = self.0.step(fingerprint, Table::charge)?;
        Ok(Charge {
            limit: Arc::clone(&self.0),
            fingerprint,
            counted_until,
        })
    }
}

/// One request a [`RateLimit::charge`] counted, which [`refund`](Self::refund) gives back.
///
/// Dropping it keeps the request counted, so `limit.charge(&key)?;` counts a request for good.
#[non_exhaustive]
pub struct Charge {
    limit: Arc<Shared>,
    fingerprint: Fingerprint,
    // the time this charge moved its key's count to, by which the charge is earned back
    counted_until: u64,
}

impl Charge {
    /// Gives the request back to the limit that charged it, such as a login charged before its password was known to be right.
    ///
    /// A charge is earned back over time, oldest first, as the limit lets the key send again.
    /// A refund gives back only what is left of this charge: nothing once the time it was
    /// counted until has passed, and less than one request while it is partly earned back. So
    /// a late refund never gives back a charge made after it, and a key never gets back more
    /// than its whole burst; once it has that back, the limit stops counting it.
    pub fn refund(self) {
        let limit = &*self.limit;
        let now = limit.now();
        let mut table = limit.table.lock().unwrap_or_else(PoisonError::into_inner);
        table.refund(limit.quota, self.fingerprint, self.counted_until, now);
    }
}

impl fmt::Debug for Charge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Charge").finish_non_exhaustive()
    }
}

impl Shared {
    fn now(&self) -> u64 {
        nanos(Instant::now().saturating_duration_since(self.started))
    }

    // Ok is the time the key is counted until
    fn step(
        &self,
        fingerprint: Fingerprint,
        step: fn(&mut Table, Quota, Fingerprint, u64) -> Outcome,
    ) -> Result<u64, RateLimited> {
        let now = self.now();
        let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        let was_full = table.is_full();
        let outcome = step(&mut table, self.quota, fingerprint, now);
        // a key that was only checked may be counted nowhere
        let counted_until = table.counted_until(fingerprint).unwrap_or(now);
        drop(table);
        match outcome {
            Outcome::Allowed => Ok(counted_until),
            Outcome::Limited(wait) => Err(RateLimited::Limited {
                retry_after: Duration::from_nanos(wait),
            }),
            Outcome::Full(wait) => {
                if !was_full {
                    tracing::warn!(
                        max_clients = self.settings.max_clients,
                        "the rate limit counts as many keys as it may, so new keys are refused until one goes idle"
                    );
                }
                Err(RateLimited::Full {
                    retry_after: Duration::from_nanos(wait),
                })
            }
        }
    }
}

impl Middleware for RateLimit {
    async fn call(&self, request: Request, next: Next) -> Response {
        match self.refusal(&request) {
            Some(response) => response,
            None => next.run(request).await,
        }
    }

    fn runs_on_handshakes(&self) -> bool {
        true
    }
}

// clones count together, so they are the same limit
impl PartialEq for RateLimit {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RateLimit {}

impl fmt::Debug for RateLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .settings
            .write(formatter.debug_struct("RateLimit"), self.0.key.is_some())
    }
}

impl fmt::Debug for RateLimitBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.settings.write(
            formatter.debug_struct("RateLimitBuilder"),
            self.key.is_some(),
        )
    }
}

impl Settings {
    fn write(&self, mut debug: fmt::DebugStruct<'_, '_>, own_key: bool) -> fmt::Result {
        debug
            .field("count", &self.count)
            .field("period", &self.period)
            .field("burst", &self.burst.unwrap_or(self.count))
            .field("max_clients", &self.max_clients)
            .field("key", &if own_key { "custom" } else { "client" })
            .finish()
    }

    fn quota(&self) -> Result<Quota, InvalidRateLimit> {
        let Self {
            count,
            period,
            burst,
            max_clients,
        } = *self;
        if count == 0 {
            return Err(InvalidRateLimit::ZeroCount);
        }
        if period.is_zero() || period > LONGEST_TIMEOUT {
            return Err(InvalidRateLimit::PeriodOutOfRange { period });
        }
        // rounded up, so the rate is never more than asked for
        let interval = nanos(period).div_ceil(u64::from(count));
        if nanos(period) < u64::from(count) {
            return Err(InvalidRateLimit::IntervalTooShort { count, period });
        }
        let burst = burst.unwrap_or(count);
        if burst == 0 {
            return Err(InvalidRateLimit::ZeroBurst);
        }
        // checked unrounded, so a burst of the count fits any period the builder takes
        let exact_window = period * burst / count;
        if exact_window > LONGEST_TIMEOUT {
            return Err(InvalidRateLimit::BurstTooLong {
                burst,
                window: exact_window,
            });
        }
        let window = interval.saturating_mul(u64::from(burst));
        if max_clients == Some(0) {
            return Err(InvalidRateLimit::ZeroMaxClients);
        }
        Ok(Quota::new(interval, window))
    }
}

impl RateLimitBuilder {
    /// How many requests a client may send at once, after sending none for a while; the count by default.
    ///
    /// A client that has used its burst gets one more request each `period / count`. A
    /// smaller burst spreads a client's requests out; a larger one lets it send more at once
    /// than the period allows on average. Building fails with [`InvalidRateLimit::ZeroBurst`]
    /// for zero, and with [`InvalidRateLimit::BurstTooLong`] when earning the burst back
    /// takes longer than 365 days.
    pub fn burst(mut self, requests: u32) -> Self {
        self.settings.burst = Some(requests);
        self
    }

    /// The most clients the limit counts at once, 100 000 by default.
    ///
    /// A client is counted until it has earned its whole burst back, then forgotten. While the
    /// limit counts this many, a request from a new client is answered with 503 and a
    /// `Retry-After` saying when room may free up at the earliest; the clients already counted
    /// are answered as before. Looking for clients to forget goes through them all, so when it
    /// frees less than a sixteenth of them, new clients are refused for the interval between
    /// requests, at least 100 ms and at most a second, before it looks again. A new client is never let through uncounted. `None`
    /// turns the cap off, so the count grows with the clients sending at once. Building fails
    /// with [`InvalidRateLimit::ZeroMaxClients`] for `Some(0)`.
    pub fn max_clients(mut self, clients: impl Into<Option<usize>>) -> Self {
        self.settings.max_clients = clients.into();
        self
    }

    /// Counts requests by what `key` makes of each, such as an API key or a user, in place of the client's address.
    ///
    /// A request for which it returns `None` is refused with a 500, and the error is logged,
    /// since a request the limit can't count is not let through. A key function that may find
    /// no key falls back to [`RateLimitKey::client`] itself.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite_core::{RateLimit, RateLimitKey};
    ///
    /// let limit = RateLimit::builder(1000, Duration::from_secs(3600))
    ///     .key(|request| {
    ///         request
    ///             .headers()
    ///             .get("x-api-key")
    ///             .map(RateLimitKey::from)
    ///             .or_else(|| RateLimitKey::client(request))
    ///     })
    ///     .build()?;
    /// # Ok::<(), thermite_core::InvalidRateLimit>(())
    /// ```
    pub fn key(
        mut self,
        key: impl Fn(&Request) -> Option<RateLimitKey> + Send + Sync + 'static,
    ) -> Self {
        self.key = Some(Arc::new(key));
        self
    }

    /// The limit, its count starting empty.
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidRateLimit`] for a count, burst or most clients of zero, a period of
    /// zero or longer than 365 days, a period shorter than a nanosecond for each request, or a
    /// burst that takes longer than 365 days to earn back.
    pub fn build(self) -> Result<RateLimit, InvalidRateLimit> {
        let quota = self.settings.quota()?;
        Ok(RateLimit(Arc::new(Shared {
            settings: self.settings,
            quota,
            key: self.key,
            fingerprinter: Fingerprinter::default(),
            started: Instant::now(),
            table: Mutex::new(Table::new(self.settings.max_clients)),
        })))
    }
}

// a clock past 584 years stops at its end, which the algorithm takes
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
