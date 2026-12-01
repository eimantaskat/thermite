use std::time::Duration;

use http::HeaderValue;

const PRELOAD_MINIMUM_SECONDS: u64 = 365 * 24 * 60 * 60;

/// A `Strict-Transport-Security` header, which tells a browser to use only `https` for the host for `max-age`, for [`HttpsRedirectMiddleware::hsts`](crate::HttpsRedirectMiddleware::hsts).
///
/// The max-age is sent in whole seconds, a fraction of a second rounded up, so only
/// `Duration::ZERO` sends `max-age=0`, which tells a browser to forget the host's HSTS.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::{Hsts, InvalidHsts};
///
/// let year = Duration::from_hours(365 * 24);
/// let hsts = Hsts::new(year).include_subdomains().preload()?;
/// assert_eq!(
///     Hsts::new(year).preload(),
///     Err(InvalidHsts::SubdomainsNotIncluded)
/// );
/// # Ok::<(), InvalidHsts>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hsts {
    max_age: Duration,
    include_subdomains: bool,
    preload: bool,
}

impl Hsts {
    /// Sends `max-age`, for the host the response comes from only.
    #[must_use]
    pub fn new(max_age: Duration) -> Self {
        Self {
            max_age,
            include_subdomains: false,
            preload: false,
        }
    }

    /// Adds `includeSubDomains`, so the browser uses only `https` for every subdomain of the host too.
    #[must_use]
    pub fn include_subdomains(mut self) -> Self {
        self.include_subdomains = true;
        self
    }

    /// Adds `preload`, which asks for the host to be listed in browsers as `https` only, before any first visit.
    ///
    /// The preload list takes a host only with a max-age of at least a year and
    /// `includeSubDomains`, so both are needed here, [`include_subdomains`](Self::include_subdomains)
    /// called before this.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHsts::MaxAgeTooShort`] for a max-age under a year, and
    /// [`InvalidHsts::SubdomainsNotIncluded`] without `includeSubDomains`.
    pub fn preload(mut self) -> Result<Self, InvalidHsts> {
        if whole_seconds(self.max_age) < PRELOAD_MINIMUM_SECONDS {
            return Err(InvalidHsts::MaxAgeTooShort {
                max_age: self.max_age,
            });
        }
        if !self.include_subdomains {
            return Err(InvalidHsts::SubdomainsNotIncluded);
        }
        self.preload = true;
        Ok(self)
    }

    // only ASCII digits and fixed directives go in, which always make a valid value
    pub(super) fn to_header_value(self) -> Option<HeaderValue> {
        let mut value = format!("max-age={}", whole_seconds(self.max_age));
        if self.include_subdomains {
            value.push_str("; includeSubDomains");
        }
        if self.preload {
            value.push_str("; preload");
        }
        HeaderValue::try_from(value).ok()
    }
}

// rounded up, so a max-age under a second is never sent as the 0 that clears HSTS
fn whole_seconds(max_age: Duration) -> u64 {
    max_age
        .as_secs()
        .saturating_add(u64::from(max_age.subsec_nanos() > 0))
}

/// Why [`Hsts::preload`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidHsts {
    /// The max-age is under a year, the least the preload list takes.
    #[error(
        "HSTS preload needs a max-age of at least a year ({PRELOAD_MINIMUM_SECONDS} seconds), not {} seconds",
        whole_seconds(*max_age)
    )]
    MaxAgeTooShort {
        /// The max-age given.
        max_age: Duration,
    },
    /// `includeSubDomains` is missing, which the preload list needs.
    #[error("HSTS preload needs includeSubDomains, called before preload")]
    SubdomainsNotIncluded,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const YEAR: Duration = Duration::from_secs(PRELOAD_MINIMUM_SECONDS);

    fn value(hsts: Hsts) -> HeaderValue {
        hsts.to_header_value().unwrap()
    }

    #[test]
    fn sends_the_max_age_in_whole_seconds_rounded_up() {
        assert_eq!(value(Hsts::new(Duration::from_millis(1500))), "max-age=2");
        assert_eq!(value(Hsts::new(Duration::from_nanos(1))), "max-age=1");
        assert_eq!(value(Hsts::new(Duration::ZERO)), "max-age=0");
        assert_eq!(
            value(Hsts::new(Duration::MAX)),
            format!("max-age={}", u64::MAX)
        );
    }

    #[test]
    fn adds_include_subdomains_and_preload() {
        let subdomains = Hsts::new(YEAR).include_subdomains();

        assert_eq!(value(subdomains), "max-age=31536000; includeSubDomains");
        assert_eq!(
            value(subdomains.preload().unwrap()),
            "max-age=31536000; includeSubDomains; preload"
        );
    }

    #[test]
    fn refuses_preload_one_second_under_a_year() {
        let short = Duration::from_secs(PRELOAD_MINIMUM_SECONDS - 1);
        let rounded_up = YEAR.checked_sub(Duration::from_millis(500)).unwrap();

        assert!(Hsts::new(rounded_up).include_subdomains().preload().is_ok());

        let error = Hsts::new(short).include_subdomains().preload().unwrap_err();

        assert_eq!(error, InvalidHsts::MaxAgeTooShort { max_age: short });
        assert_eq!(
            error.to_string(),
            "HSTS preload needs a max-age of at least a year (31536000 seconds), not 31535999 seconds"
        );
    }

    #[test]
    fn refuses_preload_without_include_subdomains() {
        let error = Hsts::new(YEAR).preload().unwrap_err();

        assert_eq!(error, InvalidHsts::SubdomainsNotIncluded);
        assert_eq!(
            error.to_string(),
            "HSTS preload needs includeSubDomains, called before preload"
        );
    }
}
