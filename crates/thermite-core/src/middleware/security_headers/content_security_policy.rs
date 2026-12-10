use http::HeaderValue;

// nothing may load, no <base> may move the links, no form may be sent
const DEFAULT: &str = "default-src 'none'; base-uri 'none'; form-action 'none'";

/// A `Content-Security-Policy` value, checked when it is built, for [`SecurityHeadersMiddleware::content_security_policy`](crate::SecurityHeadersMiddleware::content_security_policy).
///
/// The default, `default-src 'none'; base-uri 'none'; form-action 'none'`, lets a page load
/// nothing, change no link's base and send no form: what an API answering JSON needs. An app
/// serving its own pages opens it as far as they need.
///
/// ```
/// use thermite_core::{ContentSecurityPolicy, InvalidContentSecurityPolicy};
///
/// let policy = ContentSecurityPolicy::new("default-src 'self'; object-src 'none'")?;
/// assert_eq!(policy.as_str(), "default-src 'self'; object-src 'none'");
/// # Ok::<(), InvalidContentSecurityPolicy>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContentSecurityPolicy(HeaderValue);

impl ContentSecurityPolicy {
    /// A policy from its text, as the header carries it.
    ///
    /// # Errors
    ///
    /// Returns an error when the text holds a control character, a character outside printable
    /// ASCII or a comma, starts or ends with a space or tab, has no directive, names a directive
    /// with anything but letters, digits and dashes, or gives a directive twice.
    pub fn new(policy: impl AsRef<str>) -> Result<Self, InvalidContentSecurityPolicy> {
        let policy = policy.as_ref();
        let value = HeaderValue::from_str(policy)
            .map_err(|_| InvalidContentSecurityPolicy::ControlCharacter)?;
        if let Some(character) = policy
            .chars()
            .find(|&character| !character.is_ascii() || character == ',')
        {
            return Err(InvalidContentSecurityPolicy::Character { character });
        }
        if policy.trim_matches([' ', '\t']) != policy {
            return Err(InvalidContentSecurityPolicy::SurroundingWhitespace);
        }
        check_directives(policy)?;
        Ok(Self(value))
    }

    /// The policy's text, such as `default-src 'none'`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // checked to be ASCII when it was built
        self.0.to_str().unwrap_or_default()
    }

    pub(super) fn to_header_value(&self) -> HeaderValue {
        self.0.clone()
    }
}

impl Default for ContentSecurityPolicy {
    fn default() -> Self {
        Self(HeaderValue::from_static(DEFAULT))
    }
}

// directives are split by `;`, an empty one skipped; a name is ASCII letters, digits and `-`, compared without case
fn check_directives(policy: &str) -> Result<(), InvalidContentSecurityPolicy> {
    let mut names: Vec<String> = Vec::new();
    for directive in policy.split(';') {
        let Some(name) = directive.split_ascii_whitespace().next() else {
            continue;
        };
        let valid = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        if !valid {
            return Err(InvalidContentSecurityPolicy::DirectiveName {
                name: name.to_owned(),
            });
        }
        let name = name.to_ascii_lowercase();
        if names.contains(&name) {
            return Err(InvalidContentSecurityPolicy::DuplicateDirective { name });
        }
        names.push(name);
    }
    if names.is_empty() {
        return Err(InvalidContentSecurityPolicy::Empty);
    }
    Ok(())
}

/// Why [`ContentSecurityPolicy::new`] refused a policy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidContentSecurityPolicy {
    /// The policy holds a control character, which no header value can.
    #[error("the Content-Security-Policy holds a control character, which no header value can")]
    ControlCharacter,
    /// The policy holds a character outside printable ASCII, or a comma, which would start a second policy.
    #[error(
        "the Content-Security-Policy holds {character:?}: a policy is printable ASCII, without a comma, which would start a second policy"
    )]
    Character {
        /// The first character refused.
        character: char,
    },
    /// The policy starts or ends with a space or tab, which a header value can't keep.
    #[error(
        "the Content-Security-Policy starts or ends with a space or tab, which a header value can't keep"
    )]
    SurroundingWhitespace,
    /// The policy has no directive.
    #[error("the Content-Security-Policy has no directive")]
    Empty,
    /// A directive's name holds something other than letters, digits and dashes.
    #[error(
        "the Content-Security-Policy names a directive {name:?}: a name is letters, digits and dashes"
    )]
    DirectiveName {
        /// The name as given.
        name: String,
    },
    /// A directive is given twice, and a browser would ignore the second.
    #[error(
        "the Content-Security-Policy gives {name} twice, and a browser would ignore the second"
    )]
    DuplicateDirective {
        /// The directive's name, in lowercase.
        name: String,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_loading_nothing() {
        assert_eq!(
            ContentSecurityPolicy::default().as_str(),
            "default-src 'none'; base-uri 'none'; form-action 'none'"
        );
        assert_eq!(
            ContentSecurityPolicy::new(DEFAULT),
            Ok(ContentSecurityPolicy::default())
        );
    }

    #[test]
    fn keeps_a_valid_policy_as_written() {
        for policy in [
            "default-src 'self'",
            "default-src 'self';",
            "script-src 'self' https://cdn.example.com;;\tIMG-src data: ; upgrade-insecure-requests",
            "report-to csp-endpoint",
            "script-src 'nonce-rAnd0m+/aB=='; style-src 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU='",
        ] {
            let built = ContentSecurityPolicy::new(policy).unwrap();

            assert_eq!(built.as_str(), policy);
            assert_eq!(built.to_header_value(), policy);
        }
    }

    #[test]
    fn refuses_what_a_header_or_a_policy_cannot_hold() {
        for (policy, expected) in [
            (
                "default-src 'self'\r\nx-injected: 1",
                InvalidContentSecurityPolicy::ControlCharacter,
            ),
            (
                "default-src 'self'\u{7f}",
                InvalidContentSecurityPolicy::ControlCharacter,
            ),
            (
                "default-src https://bücher.example",
                InvalidContentSecurityPolicy::Character { character: 'ü' },
            ),
            (
                "default-src 'self', script-src *",
                InvalidContentSecurityPolicy::Character { character: ',' },
            ),
            (
                " default-src 'self'",
                InvalidContentSecurityPolicy::SurroundingWhitespace,
            ),
            (
                "default-src 'self';\t",
                InvalidContentSecurityPolicy::SurroundingWhitespace,
            ),
            ("", InvalidContentSecurityPolicy::Empty),
            (";;", InvalidContentSecurityPolicy::Empty),
            ("; \t;", InvalidContentSecurityPolicy::Empty),
            (
                "default_src 'self'",
                InvalidContentSecurityPolicy::DirectiveName {
                    name: "default_src".to_owned(),
                },
            ),
            (
                "'self'",
                InvalidContentSecurityPolicy::DirectiveName {
                    name: "'self'".to_owned(),
                },
            ),
            (
                "script-src 'self'; img-src *; Script-Src *",
                InvalidContentSecurityPolicy::DuplicateDirective {
                    name: "script-src".to_owned(),
                },
            ),
        ] {
            assert_eq!(
                ContentSecurityPolicy::new(policy),
                Err(expected),
                "{policy:?}"
            );
        }
    }

    #[test]
    fn says_what_to_fix() {
        for (error, advice) in [
            (InvalidContentSecurityPolicy::ControlCharacter, "control"),
            (
                InvalidContentSecurityPolicy::Character { character: ',' },
                "second policy",
            ),
            (
                InvalidContentSecurityPolicy::SurroundingWhitespace,
                "starts or ends",
            ),
            (InvalidContentSecurityPolicy::Empty, "no directive"),
            (
                InvalidContentSecurityPolicy::DirectiveName {
                    name: "a_b".to_owned(),
                },
                "\"a_b\"",
            ),
            (
                InvalidContentSecurityPolicy::DuplicateDirective {
                    name: "img-src".to_owned(),
                },
                "img-src twice",
            ),
        ] {
            assert!(error.to_string().contains(advice), "{error}");
        }
    }
}
