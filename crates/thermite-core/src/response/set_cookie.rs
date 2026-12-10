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
    expires: Option<Expires>,
    // None leaves `Path` out, so the browser takes the request's directory
    path: Option<String>,
    domain: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    partitioned: bool,
}

// when the cookie expires: a time, or a duration from when its header is written
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expires {
    At(SystemTime),
    In(Duration),
}

/// Which other sites' requests carry a cookie, its `SameSite` attribute.
///
/// Every cookie has one, as a browser left to choose treats a cookie without it differently from
/// another browser: some as `Lax`, others as sent with every request.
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
    /// The [path](SetCookie::path) is empty or doesn't start with `/`, which browsers ignore, using the request's directory instead; [`SetCookie::without_path`] says that.
    #[error(
        "the cookie `{name}` has a path that doesn't start with `/`, which browsers ignore; use .without_path() to leave it out"
    )]
    Path {
        /// The cookie's name.
        name: String,
    },
    /// The [domain](SetCookie::domain) is empty or only dots; a cookie for the request's host alone has no domain set.
    #[error(
        "the cookie `{name}` has an empty domain or one of dots alone; leave .domain() out for a cookie of the request's host alone"
    )]
    Domain {
        /// The cookie's name.
        name: String,
    },
    /// The cookie [expires](SetCookie::expires) at a time before 1970 or after 9999, which a cookie's date cannot hold.
    #[error(
        "the cookie `{name}` expires at a time a cookie's date cannot hold, before 1970 or after 9999"
    )]
    Expires {
        /// The cookie's name.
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
    /// The name starts with `__Secure-`, in any case, but the cookie was made [not secure](SetCookie::secure), which browsers refuse.
    #[error(
        "the cookie `{name}` has the `__Secure-` prefix without Secure, which browsers refuse; drop .secure(false)"
    )]
    SecurePrefix {
        /// The cookie's name.
        name: String,
    },
    /// The name starts with `__Host-`, in any case, but the cookie is [not secure](SetCookie::secure), has a [path](SetCookie::path) other than `/` or a [domain](SetCookie::domain), which browsers refuse.
    #[error(
        "the cookie `{name}` has the `__Host-` prefix, which browsers accept only with Secure, Path=/ and no Domain"
    )]
    HostPrefix {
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
            path: Some("/".to_owned()),
            domain: None,
            secure: true,
            http_only: true,
            same_site: SameSite::Lax,
            partitioned: false,
        }
    }

    /// The cookie that deletes this one: the same cookie, empty and already expired.
    ///
    /// A browser deletes a cookie only for one of the same name, path and domain, and from a page
    /// over plain HTTP only for one that isn't `Secure`, so the cookie to expire is built as the
    /// one that was set, its value aside. One set [`without_path`](Self::without_path) takes the
    /// directory of the request that set it, so only a response to a request in that directory
    /// deletes it.
    ///
    /// ```
    /// use thermite_core::SetCookie;
    ///
    /// # fn main() -> Result<(), thermite_core::InvalidCookie> {
    /// let theme = SetCookie::new("theme", "dark").path("/settings").secure(false);
    /// let deleting = theme.expire().to_header_value()?;
    /// let deleting = deleting.to_str().unwrap_or_default();
    ///
    /// assert!(deleting.starts_with("theme=\"\"; expires="));
    /// assert!(deleting.ends_with("; HttpOnly; Max-Age=0; Path=/settings; SameSite=lax"));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn expire(mut self) -> Self {
        self.value = String::new();
        self.max_age(Duration::ZERO).expires_in(Duration::ZERO)
    }

    /// How long the browser keeps the cookie, its `Max-Age` in whole seconds.
    #[must_use]
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.max_age = Some(max_age);
        self
    }

    /// When the browser drops the cookie, its `expires`, written to the second; replaces an [`expires_in`](Self::expires_in) set before.
    ///
    /// A time before 1970 or after 9999 cannot be written, and makes the cookie an
    /// [`InvalidCookie::Expires`].
    #[must_use]
    pub fn expires(mut self, expires: SystemTime) -> Self {
        self.expires = Some(Expires::At(expires));
        self
    }

    /// Drops the cookie `duration` after its header is written, its `expires`; replaces an [`expires`](Self::expires) set before.
    ///
    /// The time is worked out each time the header is written, so a cookie built once and set on
    /// many responses expires that long after each. A duration reaching past 9999 makes the
    /// cookie an [`InvalidCookie::Expires`]. [`max_age`](Self::max_age) says the same to every
    /// browser in use today, and a browser given both follows `Max-Age`.
    #[must_use]
    pub fn expires_in(mut self, duration: Duration) -> Self {
        self.expires = Some(Expires::In(duration));
        self
    }

    /// The path under which the browser sends the cookie back, `/` unless set; it must start with `/`.
    ///
    /// A path that doesn't is an [`InvalidCookie::Path`] when the header is written, since
    /// browsers would ignore it.
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Leaves out the `Path` attribute, so the browser sends the cookie back under the directory of the request that set it, such as `/account` for `/account/login`.
    ///
    /// Only a response to a request in that same directory can then delete the cookie, so a
    /// cookie that will be deleted is better given its [`path`](Self::path) explicitly.
    #[must_use]
    pub fn without_path(mut self) -> Self {
        self.path = None;
        self
    }

    /// The domain whose requests carry the cookie, its subdomains included; without it, only the request's host gets the cookie back.
    ///
    /// An empty domain, or one of dots alone such as `.`, is an [`InvalidCookie::Domain`] when
    /// the header is written.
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
    /// [partitioned](Self::partitioned) cookie with `secure(false)`,
    /// [`InvalidCookie::SecurePrefix`] for a name starting with `__Secure-` with `secure(false)`,
    /// [`InvalidCookie::HostPrefix`] for a name starting with `__Host-` without `Secure`, with a
    /// path other than `/` or with a domain, [`InvalidCookie::Path`] for
    /// a path not starting with `/`, [`InvalidCookie::Domain`] for a domain empty or of dots alone,
    /// [`InvalidCookie::Expires`] for an expiry before 1970 or after 9999, and
    /// [`InvalidCookie::NotAHeader`] when the value holds a character beyond Latin-1, or the path
    /// or domain a `;` or a control character.
    pub fn to_header_value(&self) -> Result<HeaderValue, InvalidCookie> {
        self.header_value_at(SystemTime::now())
    }

    // `now` is when the header is written, which an `expires_in` counts from
    fn header_value_at(&self, now: SystemTime) -> Result<HeaderValue, InvalidCookie> {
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
        let name = || self.name.clone();
        if self
            .path
            .as_deref()
            .is_some_and(|path| !path.starts_with('/'))
        {
            return Err(InvalidCookie::Path { name: name() });
        }
        if self
            .domain
            .as_deref()
            .is_some_and(|domain| domain.bytes().all(|byte| byte == b'.'))
        {
            return Err(InvalidCookie::Domain { name: name() });
        }
        if has_prefix(&self.name, "__secure-") && !self.secure {
            return Err(InvalidCookie::SecurePrefix { name: name() });
        }
        if has_prefix(&self.name, "__host-")
            && !(self.secure && self.path.as_deref() == Some("/") && self.domain.is_none())
        {
            return Err(InvalidCookie::HostPrefix { name: name() });
        }
        let expires = match self.expires {
            Some(Expires::At(time)) => Some(time),
            Some(Expires::In(duration)) => Some(
                now.checked_add(duration)
                    .ok_or_else(|| InvalidCookie::Expires { name: name() })?,
            ),
            None => None,
        };
        let expires = expires
            .map(|time| http_date(time).ok_or_else(|| InvalidCookie::Expires { name: name() }))
            .transpose()?;
        let not_a_header = || InvalidCookie::NotAHeader { name: name() };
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
        if let Some(domain) = &self.domain {
            attribute("Domain", Some(domain));
        }
        if let Some(expires) = &expires {
            attribute("expires", Some(expires));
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
        if let Some(path) = &self.path {
            attribute("Path", Some(path));
        }
        attribute("SameSite", Some(self.same_site.as_str()));
        if self.secure {
            attribute("Secure", None);
        }
        let attributes = [self.path.as_deref(), self.domain.as_deref()];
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

// browsers match the prefixes whatever their case; `prefix` is given lowercase
fn has_prefix(name: &str, prefix: &str) -> bool {
    name.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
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

// None for a time before 1970 or after 9999, which httpdate cannot write
fn http_date(time: SystemTime) -> Option<String> {
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    (seconds <= LATEST_HTTP_DATE)
        .then(|| httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(seconds)))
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

    fn written_at(cookie: &SetCookie, now: SystemTime) -> Result<String, InvalidCookie> {
        cookie
            .header_value_at(now)
            .map(|header| header.to_str().unwrap().to_owned())
    }

    const NOW: Duration = Duration::from_secs(1_795_806_169);

    #[test]
    fn an_expired_cookie_is_the_same_cookie_empty_with_no_time_left() {
        let cookie = SetCookie::new("old", "v")
            .path("/p")
            .domain("x.org")
            .same_site(SameSite::None)
            .partitioned()
            .http_only(false)
            .expires(UNIX_EPOCH)
            .max_age(Duration::from_secs(60));

        assert_eq!(
            written_at(&cookie.expire(), UNIX_EPOCH + NOW),
            Ok("old=\"\"; Domain=x.org; expires=Fri, 27 Nov 2026 19:02:49 GMT; Max-Age=0; Partitioned; Path=/p; SameSite=none; Secure".to_owned())
        );
        assert_eq!(
            written_at(
                &SetCookie::new("plain", "v").secure(false).expire(),
                UNIX_EPOCH + NOW
            ),
            Ok("plain=\"\"; expires=Fri, 27 Nov 2026 19:02:49 GMT; HttpOnly; Max-Age=0; Path=/; SameSite=lax".to_owned())
        );
        assert!(written(&SetCookie::new("old", "v").expire()).starts_with("old=\"\"; expires="),);
    }

    #[test]
    fn expires_a_duration_after_the_header_is_written_the_last_of_the_two_ways_winning() {
        let in_a_minute = SetCookie::new("k", "v").expires_in(Duration::from_secs(60));
        let at_epoch = in_a_minute.clone().expires(UNIX_EPOCH);

        assert_eq!(
            written_at(&in_a_minute, UNIX_EPOCH + NOW).unwrap(),
            "k=v; expires=Fri, 27 Nov 2026 19:03:49 GMT; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert_eq!(
            written_at(&in_a_minute, UNIX_EPOCH + NOW + Duration::from_secs(60)).unwrap(),
            "k=v; expires=Fri, 27 Nov 2026 19:04:49 GMT; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert!(written(&at_epoch).contains("expires=Thu, 01 Jan 1970 00:00:00 GMT"));
        assert!(
            written_at(&at_epoch.expires_in(Duration::ZERO), UNIX_EPOCH + NOW)
                .unwrap()
                .contains("expires=Fri, 27 Nov 2026 19:02:49 GMT")
        );
    }

    #[test]
    fn refuses_same_site_none_without_secure() {
        let insecure = SetCookie::new("k", "v")
            .same_site(SameSite::None)
            .secure(false);
        let expired = SetCookie::new("k", "v")
            .same_site(SameSite::None)
            .secure(false)
            .expire();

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
    fn refuses_a_secure_prefix_without_secure_whatever_its_case() {
        for name in ["__Secure-id", "__secure-id", "__SECURE-id"] {
            assert_eq!(
                SetCookie::new(name, "v").secure(false).to_header_value(),
                Err(InvalidCookie::SecurePrefix {
                    name: name.to_owned()
                }),
                "{name}"
            );
            assert!(
                SetCookie::new(name, "v")
                    .path("/a")
                    .domain("x.org")
                    .to_header_value()
                    .is_ok(),
                "{name}"
            );
        }
        assert!(
            SetCookie::new("__Secure", "v")
                .secure(false)
                .to_header_value()
                .is_ok()
        );
        assert!(
            SetCookie::new("__Secure-id", "v")
                .expire()
                .to_header_value()
                .is_ok()
        );
    }

    #[test]
    fn refuses_a_host_prefix_without_secure_with_another_path_or_with_a_domain() {
        let host = || SetCookie::new("__Host-id", "v");
        let refused = [
            host().secure(false),
            host().path("/a"),
            host().path("//"),
            host().without_path(),
            host().domain("x.org"),
            SetCookie::new("__HOST-id", "v").domain("x.org"),
        ];
        assert_eq!(
            host().domain("").to_header_value(),
            Err(InvalidCookie::Domain {
                name: "__Host-id".to_owned()
            })
        );
        assert_eq!(
            host().path("a").to_header_value(),
            Err(InvalidCookie::Path {
                name: "__Host-id".to_owned()
            })
        );

        for cookie in refused {
            let name = cookie.name().to_owned();
            assert_eq!(
                cookie.to_header_value(),
                Err(InvalidCookie::HostPrefix { name }),
                "{cookie:?}"
            );
        }
        assert_eq!(
            written(&host()),
            "__Host-id=v; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert!(host().expire().to_header_value().is_ok());
        assert!(
            SetCookie::new("__Host", "v")
                .domain("x.org")
                .to_header_value()
                .is_ok()
        );
    }

    #[test]
    fn says_what_a_prefix_needs() {
        let name = || "__Host-id".to_owned();

        assert_eq!(
            InvalidCookie::HostPrefix { name: name() }.to_string(),
            "the cookie `__Host-id` has the `__Host-` prefix, which browsers accept only with Secure, Path=/ and no Domain"
        );
        assert_eq!(
            InvalidCookie::SecurePrefix { name: name() }.to_string(),
            "the cookie `__Host-id` has the `__Secure-` prefix without Secure, which browsers refuse; drop .secure(false)"
        );
    }

    #[test]
    fn leaves_out_the_path_only_when_told_to() {
        let cookie = SetCookie::new("k", "v").without_path();

        assert_eq!(written(&cookie), "k=v; HttpOnly; SameSite=lax; Secure");
        assert_eq!(
            written(&cookie.path("/a")),
            "k=v; HttpOnly; Path=/a; SameSite=lax; Secure"
        );
    }

    #[test]
    fn refuses_a_path_browsers_would_ignore_and_an_empty_domain() {
        let path_error = Err(InvalidCookie::Path {
            name: "k".to_owned(),
        });

        for path in ["", "a", "a/b", " /a"] {
            assert_eq!(
                SetCookie::new("k", "v").path(path).to_header_value(),
                path_error,
                "{path:?}"
            );
        }
        for domain in ["", ".", ".."] {
            assert_eq!(
                SetCookie::new("k", "v").domain(domain).to_header_value(),
                Err(InvalidCookie::Domain {
                    name: "k".to_owned()
                }),
                "{domain:?}"
            );
        }
        assert_eq!(
            written(&SetCookie::new("k", "v").domain(".x")),
            "k=v; Domain=.x; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert_eq!(
            written(&SetCookie::new("k", "v").path("/").domain("x")),
            "k=v; Domain=x; HttpOnly; Path=/; SameSite=lax; Secure"
        );
    }

    #[test]
    fn refuses_a_time_a_cookie_s_date_cannot_hold() {
        let latest = UNIX_EPOCH + Duration::from_secs(LATEST_HTTP_DATE);
        let refused = Err(InvalidCookie::Expires {
            name: "k".to_owned(),
        });
        let at = |time| SetCookie::new("k", "v").expires(time).to_header_value();

        assert!(
            written(&SetCookie::new("k", "v").expires(UNIX_EPOCH))
                .contains("expires=Thu, 01 Jan 1970 00:00:00 GMT")
        );
        // a microsecond, as Windows keeps time in steps of 100 nanoseconds
        assert_eq!(
            at(UNIX_EPOCH.checked_sub(Duration::from_micros(1)).unwrap()),
            refused
        );
        assert!(
            written(&SetCookie::new("k", "v").expires(latest + Duration::from_millis(999)))
                .contains("expires=Fri, 31 Dec 9999 23:59:59 GMT")
        );
        assert_eq!(at(latest + Duration::from_secs(1)), refused);
    }

    #[test]
    fn refuses_a_duration_reaching_past_what_a_cookie_s_date_or_a_time_can_hold() {
        let now = UNIX_EPOCH + NOW;
        let until_latest = Duration::from_secs(LATEST_HTTP_DATE)
            .checked_sub(NOW)
            .unwrap();
        let refused = Err(InvalidCookie::Expires {
            name: "k".to_owned(),
        });
        let after = |duration| written_at(&SetCookie::new("k", "v").expires_in(duration), now);

        assert!(
            after(until_latest)
                .unwrap()
                .contains("expires=Fri, 31 Dec 9999 23:59:59 GMT")
        );
        assert_eq!(after(until_latest + Duration::from_secs(1)), refused);
        assert_eq!(after(Duration::MAX), refused);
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
    fn says_how_to_fix_a_path_a_domain_or_an_expiry() {
        let name = || "k".to_owned();

        assert_eq!(
            InvalidCookie::Path { name: name() }.to_string(),
            "the cookie `k` has a path that doesn't start with `/`, which browsers ignore; use .without_path() to leave it out"
        );
        assert_eq!(
            InvalidCookie::Domain { name: name() }.to_string(),
            "the cookie `k` has an empty domain or one of dots alone; leave .domain() out for a cookie of the request's host alone"
        );
        assert_eq!(
            InvalidCookie::Expires { name: name() }.to_string(),
            "the cookie `k` expires at a time a cookie's date cannot hold, before 1970 or after 9999"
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
