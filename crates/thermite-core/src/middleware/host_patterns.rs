use http::StatusCode;

use crate::connection::host_header;
use crate::handler::{Request, Response};
use crate::parse::parse_authority;
use crate::response::plain_text;

/// Host patterns given to [`TrustedHostMiddleware`](crate::TrustedHostMiddleware) or [`HttpsRedirectMiddleware`](crate::HttpsRedirectMiddleware) that they cannot use.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidHostPattern {
    /// A pattern with a `*` that is neither the whole pattern nor a leading `*.`.
    #[error(
        "the allowed host `{pattern}` has a `*` that is not a domain wildcard, which must be like `*.example.com`"
    )]
    MisplacedWildcard {
        /// The pattern as given.
        pattern: String,
    },
    /// A pattern that is not a host without a port once a leading `*.` is removed, which no `Host` header can match.
    #[error(
        "the allowed host `{pattern}` is not a host without a port, such as `example.com`, `*.example.com` or `[::1]`"
    )]
    NotAHost {
        /// The pattern as given.
        pattern: String,
    },
    /// An empty pattern, which no host can match.
    #[error(
        "an allowed host is empty, which no request can match; name the host, or `*` for any host"
    )]
    EmptyPattern,
    /// No pattern at all, which would refuse every request.
    #[error(
        "no allowed host is given, so every request would be refused; list the hosts, or `*` for any host"
    )]
    NoHosts,
}

// lowercased, as hosts are compared; none when any host is allowed
#[derive(Debug, Clone)]
pub(super) struct HostPatterns(Option<Vec<String>>);

impl HostPatterns {
    pub(super) fn new<Pattern: AsRef<str>>(
        patterns: impl IntoIterator<Item = Pattern>,
    ) -> Result<Self, InvalidHostPattern> {
        let mut listed = Vec::new();
        let mut any = false;
        for pattern in patterns {
            let pattern = pattern.as_ref();
            if pattern.is_empty() {
                return Err(InvalidHostPattern::EmptyPattern);
            }
            let wildcard_elsewhere = pattern.chars().skip(1).any(|character| character == '*');
            if wildcard_elsewhere
                || (pattern.starts_with('*') && pattern != "*" && !pattern.starts_with("*."))
            {
                return Err(InvalidHostPattern::MisplacedWildcard {
                    pattern: pattern.to_owned(),
                });
            }
            let host = pattern.strip_prefix("*.").unwrap_or(pattern);
            let is_host = parse_authority(host)
                .is_some_and(|authority| authority.as_str() == authority.host());
            if pattern != "*" && !is_host {
                return Err(InvalidHostPattern::NotAHost {
                    pattern: pattern.to_owned(),
                });
            }
            any |= pattern == "*";
            listed.push(pattern.to_lowercase());
        }
        if listed.is_empty() {
            return Err(InvalidHostPattern::NoHosts);
        }
        Ok(Self((!any).then_some(listed)))
    }

    pub(super) fn allows_any(&self) -> bool {
        self.0.is_none()
    }

    // `host` is lowercased and has no port
    pub(super) fn allows(&self, host: &str) -> bool {
        let Some(patterns) = &self.0 else {
            return true;
        };
        patterns.iter().any(|pattern| {
            *pattern == host
                || pattern
                    .strip_prefix('*')
                    .is_some_and(|domain| host.ends_with(domain))
        })
    }

    // whether `www.` and `host` is listed, `host` lowercased with no port
    pub(super) fn lists_www_of(&self, host: &str) -> bool {
        self.0
            .iter()
            .flatten()
            .any(|pattern| pattern.strip_prefix("www.") == Some(host))
    }
}

pub(super) fn invalid_host() -> Response {
    plain_text(StatusCode::BAD_REQUEST, "Invalid host header")
}

// the Host header as sent, its host lowercased without the port, and its port
pub(super) fn parsed_host(request: &Request) -> Option<(&str, String, Option<u16>)> {
    let (header, authority) = host_header(request)?;
    Some((
        header,
        authority.host().to_lowercase(),
        authority.port_u16(),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn allows_listed_hosts_and_subdomains_of_a_wildcard() {
        let patterns = HostPatterns::new(["Example.com", "*.example.com", "[::1]"]).unwrap();

        for host in ["example.com", "a.example.com", "a.b.example.com", "[::1]"] {
            assert!(patterns.allows(host), "{host}");
        }
        for host in ["evil.com", "example.com.evil", "aexample.com", ""] {
            assert!(!patterns.allows(host), "{host}");
        }
        assert!(!patterns.allows_any());
    }

    #[test]
    fn allows_any_host_for_a_lone_star() {
        let any = HostPatterns::new(["example.com", "*"]).unwrap();

        assert!(any.allows_any());
        assert!(any.allows("evil.com"));
        assert!(!any.lists_www_of("example.com"));
    }

    #[test]
    fn refuses_an_empty_list() {
        let error = HostPatterns::new::<&str>([]).unwrap_err();

        assert_eq!(error, InvalidHostPattern::NoHosts);
        assert_eq!(
            error.to_string(),
            "no allowed host is given, so every request would be refused; list the hosts, or `*` for any host"
        );
    }

    #[test]
    fn refuses_an_empty_pattern() {
        let error = HostPatterns::new(["example.com", ""]).unwrap_err();

        assert_eq!(error, InvalidHostPattern::EmptyPattern);
        assert_eq!(
            error.to_string(),
            "an allowed host is empty, which no request can match; name the host, or `*` for any host"
        );
    }

    #[test]
    fn refuses_a_pattern_that_is_not_a_host_without_a_port() {
        for pattern in [
            "*.",
            "example.com:8000",
            "https://example.com",
            "example.com/",
            "::1",
            "a@example.com",
            "exa mple.com",
        ] {
            assert_eq!(
                HostPatterns::new([pattern]).unwrap_err(),
                InvalidHostPattern::NotAHost {
                    pattern: pattern.to_owned()
                },
                "{pattern}"
            );
        }
        assert_eq!(
            HostPatterns::new(["example.com:8000"])
                .unwrap_err()
                .to_string(),
            "the allowed host `example.com:8000` is not a host without a port, such as `example.com`, `*.example.com` or `[::1]`"
        );
        assert!(HostPatterns::new(["example.com.", "*.example.com", "[::1]", "127.0.0.1"]).is_ok());
    }

    #[test]
    fn finds_the_www_form_of_a_host() {
        let patterns = HostPatterns::new(["www.example.com"]).unwrap();

        assert!(patterns.lists_www_of("example.com"));
        assert!(!patterns.lists_www_of("www.example.com"));
        assert!(!patterns.lists_www_of("other.com"));
    }

    #[test]
    fn refuses_a_wildcard_that_is_not_a_leading_domain() {
        for pattern in ["a.*.com", "*example.com", "example.*", "**", "\u{e9}*"] {
            assert_eq!(
                HostPatterns::new([pattern]).unwrap_err(),
                InvalidHostPattern::MisplacedWildcard {
                    pattern: pattern.to_owned()
                }
            );
        }
        assert_eq!(
            HostPatterns::new(["a*"]).unwrap_err().to_string(),
            "the allowed host `a*` has a `*` that is not a domain wildcard, which must be like `*.example.com`"
        );
    }
}
