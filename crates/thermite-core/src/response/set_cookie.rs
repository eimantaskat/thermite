use std::fmt::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::HeaderValue;

use super::LATEST_HTTP_DATE;

// the characters Python's http.cookies allows unquoted, in a name or a value
const LEGAL: &[u8] = b"!#$%&'*+-.^_`|~:";
// those a quoted value keeps as they are
const UNESCAPED: &[u8] = b" ()/<=>?@[]{}";
// the attributes of a Morsel, which a cookie may not be named after
const RESERVED: [&str; 10] = [
    "expires",
    "path",
    "comment",
    "domain",
    "max-age",
    "secure",
    "httponly",
    "version",
    "samesite",
    "partitioned",
];

/// A cookie to set, written into a `Set-Cookie` header as Starlette's `Response.set_cookie` writes it.
///
/// As in Starlette, a cookie has `Path=/` and `SameSite=lax` unless told otherwise. Unlike
/// Starlette, it is also `Secure` and `HttpOnly` unless told otherwise, so it travels only over
/// HTTPS and the page's JavaScript cannot read it. Chrome and Firefox treat `http://localhost`
/// as secure, so local development there still gets the cookie; Safari doesn't, nor does a LAN
/// address over plain HTTP.
///
/// ```
/// use std::time::Duration;
///
/// use thermite_core::{SameSite, SetCookie};
///
/// # fn main() -> Result<(), thermite_core::InvalidCookie> {
/// let session = SetCookie::new("session", "abc")
///     .max_age(Duration::from_secs(3600))
///     .same_site(SameSite::Strict);
/// let theme = SetCookie::new("theme", "dark").http_only(false);
///
/// assert_eq!(
///     session.to_header_value()?,
///     "session=abc; HttpOnly; Max-Age=3600; Path=/; SameSite=strict; Secure"
/// );
/// assert_eq!(theme.to_header_value()?, "theme=dark; Path=/; SameSite=lax; Secure");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetCookie {
    name: String,
    value: String,
    max_age: Option<Duration>,
    expires: Option<SystemTime>,
    path: String,
    domain: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    partitioned: bool,
}

/// Which other sites' requests carry a cookie, its `SameSite` attribute.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SameSite {
    /// Only requests from the cookie's own site.
    Strict,
    /// Requests from the cookie's own site, and links followed to it from other sites.
    #[default]
    Lax,
    /// Every request, which browsers allow only for a `Secure` cookie, so one made not secure is an [`InvalidCookie::SameSiteNoneWithoutSecure`].
    None,
}

impl SameSite {
    // lowercase, as Starlette's default `samesite="lax"` writes it
    fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Lax => "lax",
            Self::None => "none",
        }
    }
}

/// A cookie that cannot be written into a `Set-Cookie` header.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidCookie {
    /// The name is empty, holds a character Python's cookies refuse in a name, or is an attribute's, such as `expires`.
    #[error(
        "`{name}` is not a cookie name: it must be letters, digits or any of {}, and not an attribute such as `expires`",
        String::from_utf8_lossy(LEGAL)
    )]
    Name {
        /// The name as given.
        name: String,
    },
    /// The value holds a character beyond Latin-1, or the path or domain one a header cannot hold, such as a `;`.
    #[error(
        "the cookie `{name}` cannot be written in a Set-Cookie header: its value may only hold Latin-1, and its path and domain no `;` or control character"
    )]
    NotAHeader {
        /// The cookie's name.
        name: String,
    },
    /// The cookie is sent with every request, `SameSite=None`, but was made [not secure](SetCookie::secure), which browsers refuse; Starlette writes it anyway.
    #[error(
        "the cookie `{name}` has SameSite=None without Secure, which browsers refuse; drop .secure(false)"
    )]
    SameSiteNoneWithoutSecure {
        /// The cookie's name.
        name: String,
    },
    /// The cookie is [partitioned](SetCookie::partitioned) but was made [not secure](SetCookie::secure), which browsers refuse; Starlette writes it anyway.
    #[error(
        "the cookie `{name}` is Partitioned without Secure, which browsers refuse; drop .secure(false)"
    )]
    PartitionedWithoutSecure {
        /// The cookie's name.
        name: String,
    },
}

impl SetCookie {
    /// A cookie named `name` holding `value`, sent back over HTTPS on every path of the site until the browser closes, and hidden from the page's JavaScript.
    #[must_use]
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            max_age: None,
            expires: None,
            path: "/".to_owned(),
            domain: None,
            secure: true,
            http_only: true,
            same_site: SameSite::Lax,
            partitioned: false,
        }
    }

    /// The cookie that deletes the one named `name`, as Starlette's `delete_cookie` writes it: empty and already expired.
    ///
    /// A cookie set with a path or domain is deleted only by one with the same path and domain.
    /// The deleting cookie is `Secure` too, which a browser ignores from a page over plain HTTP,
    /// so a cookie made with [`secure(false)`](Self::secure) is deleted there by
    /// `SetCookie::expired(name).secure(false)`.
    #[must_use]
    pub fn expired(name: impl Into<String>) -> Self {
        Self::new(name, "")
            .max_age(Duration::ZERO)
            .expires(SystemTime::now())
    }

    /// How long the browser keeps the cookie, its `Max-Age` in whole seconds.
    #[must_use]
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.max_age = Some(max_age);
        self
    }

    /// When the browser drops the cookie, its `expires`, written to the second.
    #[must_use]
    pub fn expires(mut self, expires: SystemTime) -> Self {
        self.expires = Some(expires);
        self
    }

    /// The path under which the browser sends the cookie back, `/` unless set.
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// The domain whose requests carry the cookie, its subdomains included.
    #[must_use]
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    /// Whether the browser sends the cookie back only over HTTPS, its `Secure` attribute; `true` unless set.
    ///
    /// `false` lets the cookie travel over plain HTTP too, where anyone on the network can read it.
    #[must_use]
    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Whether the cookie is kept from the page's JavaScript, its `HttpOnly` attribute; `true` unless set.
    ///
    /// `false` is for a cookie the page itself reads, such as a theme, never for a session.
    #[must_use]
    pub fn http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    /// Which other sites' requests carry the cookie, [`SameSite::Lax`] unless set.
    #[must_use]
    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        self
    }

    /// Keeps a separate cookie for each top-level site the page is embedded in, its `Partitioned` attribute, which browsers allow only for a `Secure` cookie.
    #[must_use]
    pub fn partitioned(mut self) -> Self {
        self.partitioned = true;
        self
    }

    /// The cookie's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The `Set-Cookie` header's value: the cookie, then its attributes in alphabetical order, as Python's `SimpleCookie` writes them.
    ///
    /// A value with a character other than letters, digits and `!#$%&'*+-.^_`|~:` is quoted, a
    /// `"` or `\` in it escaped with a `\`, and other characters with their octal code, such as
    /// `\073` for `;`.
    ///
    /// # Errors
    ///
    /// [`InvalidCookie::Name`] when Python's cookies would refuse the name,
    /// [`InvalidCookie::SameSiteNoneWithoutSecure`] for [`SameSite::None`] with
    /// [`secure(false)`](Self::secure), [`InvalidCookie::PartitionedWithoutSecure`] for a
    /// [partitioned](Self::partitioned) cookie with `secure(false)`, and
    /// [`InvalidCookie::NotAHeader`] when the value holds a character beyond Latin-1, or the path
    /// or domain a `;` or a control character.
    pub fn to_header_value(&self) -> Result<HeaderValue, InvalidCookie> {
        if !is_legal(&self.name) || RESERVED.contains(&self.name.to_ascii_lowercase().as_str()) {
            return Err(InvalidCookie::Name {
                name: self.name.clone(),
            });
        }
        if self.same_site == SameSite::None && !self.secure {
            return Err(InvalidCookie::SameSiteNoneWithoutSecure {
                name: self.name.clone(),
            });
        }
        if self.partitioned && !self.secure {
            return Err(InvalidCookie::PartitionedWithoutSecure {
                name: self.name.clone(),
            });
        }
        let not_a_header = || InvalidCookie::NotAHeader {
            name: self.name.clone(),
        };
        let mut cookie = format!(
            "{}={}",
            self.name,
            quote(&self.value).ok_or_else(not_a_header)?
        );
        let mut attribute = |name: &str, value: Option<&str>| {
            cookie.push_str("; ");
            cookie.push_str(name);
            if let Some(value) = value {
                cookie.push('=');
                cookie.push_str(value);
            }
        };
        if let Some(domain) = self.domain.as_deref().filter(|domain| !domain.is_empty()) {
            attribute("Domain", Some(domain));
        }
        if let Some(expires) = self.expires {
            attribute("expires", Some(&http_date(expires)));
        }
        if self.http_only {
            attribute("HttpOnly", None);
        }
        if let Some(max_age) = self.max_age {
            attribute("Max-Age", Some(&max_age.as_secs().to_string()));
        }
        if self.partitioned {
            attribute("Partitioned", None);
        }
        if !self.path.is_empty() {
            attribute("Path", Some(&self.path));
        }
        attribute("SameSite", Some(self.same_site.as_str()));
        if self.secure {
            attribute("Secure", None);
        }
        let attributes = [Some(self.path.as_str()), self.domain.as_deref()];
        if attributes
            .into_iter()
            .flatten()
            .any(|text| text.contains(';'))
        {
            return Err(not_a_header());
        }
        // Latin-1, as Starlette encodes its headers, which only a path or domain can still hold
        let bytes: Option<Vec<u8>> = cookie
            .chars()
            .map(|character| u8::try_from(u32::from(character)).ok())
            .collect();
        bytes
            .and_then(|bytes| HeaderValue::from_bytes(&bytes).ok())
            .ok_or_else(not_a_header)
    }
}

fn is_legal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(is_legal_byte)
}

fn is_legal_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || LEGAL.contains(&byte)
}

// Python's http.cookies._quote; `None` for a character beyond Latin-1, which Starlette fails to encode
fn quote(value: &str) -> Option<String> {
    if is_legal(value) {
        return Some(value.to_owned());
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        let code = u8::try_from(u32::from(character)).ok()?;
        match code {
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            _ if is_legal_byte(code) || UNESCAPED.contains(&code) => quoted.push(character),
            _ => {
                let _ = write!(quoted, "\\{code:03o}");
            }
        }
    }
    quoted.push('"');
    Some(quoted)
}

// httpdate refuses a time before 1970 or after 9999, so one outside is written as the nearest it can write
fn http_date(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        .min(LATEST_HTTP_DATE);
    httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(seconds))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn written(cookie: &SetCookie) -> String {
        cookie
            .to_header_value()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn writes_a_secure_http_only_cookie_unless_told_otherwise() {
        let plain = SetCookie::new("plain", "v").secure(false).http_only(false);

        assert_eq!(
            written(&SetCookie::new("session", "v")),
            "session=v; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert_eq!(written(&plain), "plain=v; Path=/; SameSite=lax");
        assert_eq!(
            written(&plain.secure(true).http_only(true)),
            "plain=v; HttpOnly; Path=/; SameSite=lax; Secure"
        );
    }

    #[test]
    fn writes_every_attribute_in_alphabetical_order_as_simple_cookie_does() {
        let cookie = SetCookie::new("session", "a b;c")
            .max_age(Duration::from_secs(60))
            .expires(UNIX_EPOCH + Duration::from_secs(1_795_806_169))
            .domain("x.org")
            .same_site(SameSite::Strict)
            .partitioned();

        assert_eq!(
            written(&cookie),
            "session=\"a b\\073c\"; Domain=x.org; expires=Fri, 27 Nov 2026 19:02:49 GMT; HttpOnly; Max-Age=60; Partitioned; Path=/; SameSite=strict; Secure"
        );
    }

    #[test]
    fn quotes_a_value_escaping_quotes_backslashes_and_latin_1_as_python_does() {
        assert_eq!(quote("é\"\\").unwrap(), "\"\\351\\\"\\\\\"");
        assert_eq!(quote("a=b,c d").unwrap(), "\"a=b\\054c d\"");
        assert_eq!(quote("").unwrap(), "\"\"");
        assert_eq!(quote("€"), None);
    }

    #[test]
    fn an_expired_cookie_is_empty_with_no_time_left() {
        let cookie = SetCookie::expired("old")
            .path("/p")
            .same_site(SameSite::None);
        let header = written(&cookie);

        assert!(header.starts_with("old=\"\"; expires="), "{header}");
        assert!(
            header.ends_with(" GMT; HttpOnly; Max-Age=0; Path=/p; SameSite=none; Secure"),
            "{header}"
        );
    }

    #[test]
    fn refuses_same_site_none_without_secure() {
        let insecure = SetCookie::new("k", "v")
            .same_site(SameSite::None)
            .secure(false);
        let expired = SetCookie::expired("k")
            .same_site(SameSite::None)
            .secure(false);

        for cookie in [insecure, expired] {
            assert_eq!(
                cookie.to_header_value(),
                Err(InvalidCookie::SameSiteNoneWithoutSecure {
                    name: "k".to_owned()
                }),
                "{cookie:?}"
            );
        }
        assert_eq!(
            written(&SetCookie::new("k", "v").same_site(SameSite::None)),
            "k=v; HttpOnly; Path=/; SameSite=none; Secure"
        );
    }

    #[test]
    fn refuses_partitioned_without_secure() {
        let insecure = SetCookie::new("k", "v").partitioned().secure(false);

        assert_eq!(
            insecure.to_header_value(),
            Err(InvalidCookie::PartitionedWithoutSecure {
                name: "k".to_owned()
            })
        );
        assert_eq!(
            written(&SetCookie::new("k", "v").partitioned()),
            "k=v; HttpOnly; Partitioned; Path=/; SameSite=lax; Secure"
        );
    }

    #[test]
    fn leaves_out_an_empty_path_or_domain_as_simple_cookie_does() {
        let cookie = SetCookie::new("k", "v").path("").domain("");

        assert_eq!(written(&cookie), "k=v; HttpOnly; SameSite=lax; Secure");
    }

    #[test]
    fn writes_a_time_outside_what_a_date_can_hold_as_the_nearest_one() {
        let early = SetCookie::new("k", "v").expires(UNIX_EPOCH - Duration::from_secs(1));
        let late = SetCookie::new("k", "v")
            .expires(UNIX_EPOCH + Duration::from_secs(LATEST_HTTP_DATE + 86_400));

        assert!(written(&early).contains("expires=Thu, 01 Jan 1970 00:00:00 GMT"));
        assert!(written(&late).contains("expires=Fri, 31 Dec 9999 23:59:59 GMT"));
    }

    #[test]
    fn refuses_a_name_python_s_cookies_refuse() {
        for name in ["bad key", "", "expires", "Max-Age", "a;b", "é"] {
            assert_eq!(
                SetCookie::new(name, "v").to_header_value(),
                Err(InvalidCookie::Name {
                    name: name.to_owned()
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn refuses_what_a_header_cannot_hold() {
        let refused = [
            SetCookie::new("k", "€"),
            SetCookie::new("k", "v").path("/a;Secure"),
            SetCookie::new("k", "v").domain("x.org\r\nx-injected: 1"),
            SetCookie::new("k", "v").domain("€.org"),
        ];

        for cookie in refused {
            assert_eq!(
                cookie.to_header_value(),
                Err(InvalidCookie::NotAHeader {
                    name: "k".to_owned()
                }),
                "{cookie:?}"
            );
        }
    }

    #[test]
    fn writes_a_latin_1_path_as_its_own_bytes() {
        let header = SetCookie::new("k", "v")
            .path("/café")
            .to_header_value()
            .unwrap();

        assert_eq!(
            header.as_bytes(),
            b"k=v; HttpOnly; Path=/caf\xe9; SameSite=lax; Secure"
        );
    }

    #[test]
    fn names_the_cookie() {
        assert_eq!(SetCookie::new("theme", "dark").name(), "theme");
    }

    proptest! {
        #[test]
        fn any_latin_1_value_makes_a_header(value in "[\\x00-\\u{ff}]*") {
            prop_assert!(SetCookie::new("k", value).to_header_value().is_ok());
        }
    }
}
