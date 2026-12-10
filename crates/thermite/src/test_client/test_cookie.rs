/// A cookie a test gives the [`TestClient`](crate::TestClient), sent with every request it matches from then on.
///
/// Without a [domain](Self::domain) it goes to every host, and without a [path](Self::path)
/// to every path. Its name must be a token, and its value printable ASCII without `;` and
/// without a space at either end, which takes in every value [`SetCookie`](crate::SetCookie)
/// can write, quoted ones included; [`TestClient::set_cookie`](crate::TestClient::set_cookie)
/// refuses anything else. A request given its own `Cookie` header is the way to send a cookie
/// the app should find malformed.
///
/// ```
/// use thermite::TestCookie;
///
/// let admin = TestCookie::new("session", "alice")
///     .domain("admin.example.com")
///     .path("/admin");
/// assert_eq!(admin.name(), "session");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCookie {
    name: String,
    value: String,
    domain: Option<String>,
    path: String,
}

/// Why [`TestClient::set_cookie`](crate::TestClient::set_cookie) refused a [`TestCookie`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidTestCookie {
    /// A name that is empty or not a token, such as one holding `=`, `;` or a space.
    #[error("the cookie name `{name}` is not a token")]
    Name {
        /// The name as given.
        name: String,
    },
    /// A value with a character other than printable ASCII, a `;`, or a space at either end.
    #[error(
        "the value of the cookie `{name}` holds a `;`, a character that isn't printable ASCII, or a space at either end"
    )]
    Value {
        /// The cookie's name.
        name: String,
    },
    /// A domain that is not a host name or IPv4 address: one with a port, a leading or trailing
    /// dot, an empty label, or a label that starts or ends with `-`.
    #[error("the cookie domain `{domain}` is not a host name or IPv4 address")]
    Domain {
        /// The domain as given.
        domain: String,
    },
    /// A path that does not start with `/`, or holds a `;` or a character that isn't printable ASCII.
    #[error(
        "the cookie path `{path}` must start with `/` and hold only printable ASCII without `;`"
    )]
    Path {
        /// The path as given.
        path: String,
    },
}

impl TestCookie {
    /// A cookie `name` holding `value`, sent to every host and path.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            domain: None,
            path: "/".to_owned(),
        }
    }

    /// Sends the cookie only to `domain` and the hosts under it, as a `Domain` attribute does, such as `example.com` for `api.example.com` too.
    ///
    /// It is a host name or an IPv4 address, without a port, a leading or trailing dot, an empty
    /// label or a label that starts or ends with `-`, compared without regard to case.
    #[must_use]
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    /// Sends the cookie only to `path` and the paths below it, `/` by default, as a `Path` attribute does.
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// The cookie's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    // the parts the jar stores, once each is checked
    pub(super) fn into_checked(self) -> Result<CheckedCookie, InvalidTestCookie> {
        if !is_token(&self.name) {
            return Err(InvalidTestCookie::Name { name: self.name });
        }
        if !is_value(&self.value) {
            return Err(InvalidTestCookie::Value { name: self.name });
        }
        let domain = match self.domain {
            Some(domain) if is_domain(&domain) => Some(domain.to_ascii_lowercase()),
            Some(domain) => return Err(InvalidTestCookie::Domain { domain }),
            None => None,
        };
        if !is_path(&self.path) {
            return Err(InvalidTestCookie::Path { path: self.path });
        }
        Ok(CheckedCookie {
            name: self.name,
            value: self.value,
            domain,
            path: self.path,
        })
    }
}

pub(super) struct CheckedCookie {
    pub(super) name: String,
    pub(super) value: String,
    pub(super) domain: Option<String>,
    pub(super) path: String,
}

// RFC 9110's token
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn is_printable(byte: u8) -> bool {
    (b' '..=b'~').contains(&byte)
}

// what the server reads back as it was sent: a `;` would start another cookie, and a space at either end is stripped
fn is_value(text: &str) -> bool {
    text.bytes().all(|byte| is_printable(byte) && byte != b';')
        && !text.starts_with(' ')
        && !text.ends_with(' ')
}

// dot-separated labels of letters, digits and inner hyphens; a stray dot or a port is refused rather than dropped
fn is_domain(text: &str) -> bool {
    text.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn is_path(text: &str) -> bool {
    text.starts_with('/') && text.bytes().all(|byte| is_printable(byte) && byte != b';')
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn checked(cookie: TestCookie) -> Result<(), InvalidTestCookie> {
        cookie.into_checked().map(|_| ())
    }

    #[test]
    fn takes_a_token_name_and_a_printable_value_quoted_or_not() {
        for value in ["alice", "", "a=b", "\"a b\"", "\"\\073\"", "a,b", "a b"] {
            assert_eq!(
                checked(TestCookie::new("session", value)),
                Ok(()),
                "{value}"
            );
        }
        assert_eq!(checked(TestCookie::new("a!#$%&'*+-.^_`|~1", "x")), Ok(()));
        assert_eq!(TestCookie::new("session", "x").name(), "session");
    }

    #[test]
    fn refuses_a_name_that_is_not_a_token() {
        for name in ["", "a b", "a=b", "a;b", "a\"b", "é", "a\tb"] {
            assert_eq!(
                checked(TestCookie::new(name, "x")),
                Err(InvalidTestCookie::Name {
                    name: name.to_owned()
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn refuses_a_value_with_a_semicolon_a_control_character_or_an_edge_space() {
        for value in ["a;b", "a\nb", "a\u{7f}", " a", "a ", "é", "a\tb"] {
            assert_eq!(
                checked(TestCookie::new("session", value)),
                Err(InvalidTestCookie::Value {
                    name: "session".to_owned()
                }),
                "{value:?}"
            );
        }
    }

    #[test]
    fn takes_a_host_name_or_address_as_domain_and_lowercases_it() {
        let cookie = TestCookie::new("session", "x")
            .domain("API.Example.com")
            .into_checked()
            .unwrap();
        assert_eq!(cookie.domain.as_deref(), Some("api.example.com"));
        assert_eq!(
            checked(TestCookie::new("session", "x").domain("127.0.0.1")),
            Ok(())
        );

        for domain in [
            "",
            ".example.com",
            "example.com.",
            "example..com",
            "-api.example.com",
            "api-.example.com",
            "example.com:8000",
            "exa mple.com",
            "a;b",
        ] {
            assert_eq!(
                checked(TestCookie::new("session", "x").domain(domain)),
                Err(InvalidTestCookie::Domain {
                    domain: domain.to_owned()
                }),
                "{domain}"
            );
        }
    }

    #[test]
    fn takes_a_path_from_the_root_without_a_semicolon() {
        assert_eq!(
            checked(TestCookie::new("session", "x").path("/admin/a b")),
            Ok(())
        );
        for path in ["", "admin", "/a;b", "/a\nb", "/é"] {
            assert_eq!(
                checked(TestCookie::new("session", "x").path(path)),
                Err(InvalidTestCookie::Path {
                    path: path.to_owned()
                }),
                "{path:?}"
            );
        }
    }

    #[test]
    fn each_refusal_names_what_to_fix() {
        let message = InvalidTestCookie::Domain {
            domain: ".example.com".to_owned(),
        }
        .to_string();

        assert!(message.contains("`.example.com`"), "{message}");
    }
}
