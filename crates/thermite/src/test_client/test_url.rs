use std::borrow::Cow;
use std::fmt::Write as _;

use http::Uri;
use http::uri::{Authority, Scheme};

/// A base URL given to [`TestClient::with_base_url`](crate::TestClient::with_base_url) that is not an `http` or `https` URL without a query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the base URL `{url}` must be an http or https URL without a query")]
pub struct InvalidBaseUrl {
    url: String,
}

impl InvalidBaseUrl {
    /// The base URL as given.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

// what every request is sent to unless it names an absolute URL, httpx's base_url
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BaseUrl {
    secure: bool,
    authority: Authority,
    // without a trailing slash, so a request's path follows it
    path: String,
}

impl Default for BaseUrl {
    fn default() -> Self {
        Self {
            secure: true,
            authority: Authority::from_static("testserver"),
            path: String::new(),
        }
    }
}

impl BaseUrl {
    pub(super) fn parse(url: &str) -> Result<Self, InvalidBaseUrl> {
        let invalid = || InvalidBaseUrl {
            url: url.to_owned(),
        };
        let target = TestUrl::absolute(url).ok_or_else(invalid)?;
        if target.path_and_query.contains('?') {
            return Err(invalid());
        }
        Ok(Self {
            secure: target.secure,
            authority: target.authority,
            path: target.path_and_query.trim_end_matches('/').to_owned(),
        })
    }

    // a path is put after the base URL's own, as httpx merges them; an absolute URL replaces it
    pub(super) fn join(&self, target: &str) -> Option<TestUrl> {
        if target.starts_with('/') {
            return Some(TestUrl {
                secure: self.secure,
                authority: self.authority.clone(),
                path_and_query: format!("{}{}", self.path, encode_non_ascii(target)),
            });
        }
        TestUrl::absolute(target)
    }
}

// where one request goes: the scheme, the authority and the path with its query
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TestUrl {
    pub(super) secure: bool,
    pub(super) authority: Authority,
    pub(super) path_and_query: String,
}

impl TestUrl {
    fn absolute(url: &str) -> Option<Self> {
        let uri: Uri = encode_non_ascii(url).parse().ok()?;
        let secure = match uri.scheme() {
            Some(scheme) if *scheme == Scheme::HTTPS => true,
            Some(scheme) if *scheme == Scheme::HTTP => false,
            _ => return None,
        };
        let mut authority = uri.authority()?.clone();
        if authority.as_str().contains('@') {
            return None;
        }
        // httpx leaves the scheme's default port out of the URL, and so out of the Host header
        if authority.port_u16() == Some(default_port(secure)) {
            authority = authority.host().parse().ok()?;
        }
        let path_and_query = uri
            .path_and_query()
            .map_or("/", |path_and_query| path_and_query.as_str());
        Some(Self {
            secure,
            authority,
            path_and_query: path_and_query.to_owned(),
        })
    }

    pub(super) fn to_uri_string(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{}{}", self.authority, self.path_and_query)
    }

    pub(super) fn host(&self) -> String {
        self.authority.host().to_ascii_lowercase()
    }

    pub(super) fn path(&self) -> &str {
        match self.path_and_query.split_once('?') {
            Some((path, _)) => path,
            None => &self.path_and_query,
        }
    }

    fn port(&self) -> u16 {
        self.authority
            .port_u16()
            .unwrap_or(default_port(self.secure))
    }

    // the scheme, host and port, which httpx compares to decide whether credentials go along
    pub(super) fn same_origin(&self, other: &Self) -> bool {
        self.secure == other.secure && self.host() == other.host() && self.port() == other.port()
    }

    // http to https on the same host and default ports, which httpx lets keep its Authorization header
    pub(super) fn is_upgraded_to(&self, other: &Self) -> bool {
        !self.secure
            && other.secure
            && self.host() == other.host()
            && self.port() == 80
            && other.port() == 443
    }

    // the URL a Location header names, resolved against this one as RFC 3986 says
    pub(super) fn resolve(&self, reference: &str) -> Option<Self> {
        let reference = reference.split_once('#').map_or(reference, |(url, _)| url);
        let reference = &*encode_non_ascii(reference);
        // a scheme is what comes before a `:` that no `/` or `?` precedes
        let has_scheme = reference
            .split([':', '/', '?'])
            .next()
            .is_some_and(|before| {
                reference
                    .get(before.len()..)
                    .is_some_and(|rest| rest.starts_with(':'))
            });
        if has_scheme {
            return Self::absolute(reference);
        }
        if let Some(network_path) = reference.strip_prefix("//") {
            let scheme = if self.secure { "https" } else { "http" };
            return Self::absolute(&format!("{scheme}://{network_path}"));
        }
        let path_and_query = if reference.is_empty() {
            self.path_and_query.clone()
        } else if reference.starts_with('?') {
            format!("{}{reference}", self.path())
        } else if reference.starts_with('/') {
            reference.to_owned()
        } else {
            let directory = self
                .path()
                .rsplit_once('/')
                .map_or("", |(directory, _)| directory);
            format!("{directory}/{reference}")
        };
        let (path, query) = match path_and_query.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (path_and_query.as_str(), None),
        };
        let mut path_and_query = remove_dot_segments(path);
        if let Some(query) = query {
            path_and_query.push('?');
            path_and_query.push_str(query);
        }
        Some(Self {
            secure: self.secure,
            authority: self.authority.clone(),
            path_and_query,
        })
    }
}

// each byte past ASCII as its percent escape, as an HTTP client sends a path or query typed with them
fn encode_non_ascii(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    let mut encoded = String::with_capacity(text.len() * 3);
    for character in text.chars() {
        if character.is_ascii() {
            encoded.push(character);
        } else {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes() {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    Cow::Owned(encoded)
}

fn default_port(secure: bool) -> u16 {
    if secure { 443 } else { 80 }
}

// RFC 3986's dot-segment removal, so `/a/b/../c` becomes `/a/c`
fn remove_dot_segments(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    let mut parts = path.split('/').skip(1).peekable();
    let mut trailing_slash = false;
    while let Some(segment) = parts.next() {
        let last = parts.peek().is_none();
        match segment {
            "." => trailing_slash = last,
            ".." => {
                segments.pop();
                trailing_slash = last;
            }
            _ => {
                segments.push(segment);
                trailing_slash = false;
            }
        }
    }
    let mut resolved = String::new();
    for segment in &segments {
        resolved.push('/');
        resolved.push_str(segment);
    }
    if trailing_slash || resolved.is_empty() {
        resolved.push('/');
    }
    resolved
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn url(text: &str) -> Option<TestUrl> {
        TestUrl::absolute(text)
    }

    fn resolved(base: &str, reference: &str) -> Option<String> {
        Some(url(base)?.resolve(reference)?.to_uri_string())
    }

    #[test]
    fn a_base_url_puts_its_path_before_the_requests() {
        let base = BaseUrl::parse("https://example.com/api/").ok();

        let joined = base.and_then(|base| base.join("/items?q=1"));

        assert_eq!(
            joined.map(|url| url.to_uri_string()).as_deref(),
            Some("https://example.com/api/items?q=1")
        );
    }

    #[test]
    fn percent_encodes_characters_past_ascii_in_a_path_an_absolute_url_or_a_location() {
        let joined = BaseUrl::default().join("/caf\u{e9}?q=\u{e9}");
        let absolute = BaseUrl::default().join("http://other.test/\u{e9}");

        assert_eq!(
            joined.map(|url| url.to_uri_string()).as_deref(),
            Some("https://testserver/caf%C3%A9?q=%C3%A9")
        );
        assert_eq!(
            absolute.map(|url| url.to_uri_string()).as_deref(),
            Some("http://other.test/%C3%A9")
        );
        assert_eq!(
            resolved("https://testserver/a/b", "\u{e9}").as_deref(),
            Some("https://testserver/a/%C3%A9")
        );
    }

    #[test]
    fn an_absolute_url_replaces_the_base_url() {
        let joined = BaseUrl::default().join("http://other.test:8000");

        assert_eq!(
            joined.map(|url| url.to_uri_string()).as_deref(),
            Some("http://other.test:8000/")
        );
    }

    #[test]
    fn leaves_out_the_default_port_of_the_scheme_as_httpx_does() {
        for (given, expected) in [
            ("https://example.com:443/x", "https://example.com/x"),
            ("http://example.com:80", "http://example.com/"),
            ("http://[::1]:80/x", "http://[::1]/x"),
            ("http://example.com:443/x", "http://example.com:443/x"),
            ("https://example.com:8443/x", "https://example.com:8443/x"),
        ] {
            assert_eq!(
                url(given).map(|url| url.to_uri_string()).as_deref(),
                Some(expected),
                "{given}"
            );
        }
    }

    #[test]
    fn refuses_a_base_url_that_is_not_http_or_has_a_query() {
        for invalid in [
            "ftp://example.com",
            "example.com",
            "/api",
            "https://example.com/?q=1",
            "http://user@example.com",
        ] {
            assert_eq!(
                BaseUrl::parse(invalid).map_err(|error| error.url().to_owned()),
                Err(invalid.to_owned())
            );
        }
    }

    #[test]
    fn resolves_a_location_as_a_browser_does() {
        let base = "http://testserver/a/b/page?x=1";
        for (reference, expected) in [
            ("https://other.test/c", "https://other.test/c"),
            ("//other.test/c", "http://other.test/c"),
            ("/c?y=2", "http://testserver/c?y=2"),
            ("c", "http://testserver/a/b/c"),
            ("../c", "http://testserver/a/c"),
            ("../../../c", "http://testserver/c"),
            ("./", "http://testserver/a/b/"),
            ("..", "http://testserver/a/"),
            ("?y=2", "http://testserver/a/b/page?y=2"),
            ("", "http://testserver/a/b/page?x=1"),
            ("c#part", "http://testserver/a/b/c"),
            ("/a/./b/../c/", "http://testserver/a/c/"),
        ] {
            assert_eq!(
                resolved(base, reference).as_deref(),
                Some(expected),
                "{reference}"
            );
        }
        assert_eq!(resolved(base, "mailto:someone@example.com"), None);
    }

    #[test]
    fn compares_origins_with_default_ports() {
        let plain = url("http://example.com/");
        let explicit = url("http://EXAMPLE.com:80/x");
        let secure = url("https://example.com/");
        let other_port = url("https://example.com:8443/");

        assert!(plain.zip(explicit).is_some_and(|(a, b)| a.same_origin(&b)));
        assert!(
            url("http://example.com/")
                .zip(secure.clone())
                .is_some_and(|(a, b)| !a.same_origin(&b) && a.is_upgraded_to(&b))
        );
        assert!(
            url("http://example.com/")
                .zip(other_port)
                .is_some_and(|(a, b)| !a.is_upgraded_to(&b))
        );
    }

    proptest! {
        #[test]
        fn a_resolved_path_has_no_dot_segments_left(
            segments in proptest::collection::vec("[a-z.]{0,3}", 0..8),
        ) {
            let path = format!("/{}", segments.join("/"));

            let resolved = remove_dot_segments(&path);

            prop_assert!(resolved.starts_with('/'));
            prop_assert!(resolved.split('/').all(|segment| segment != "." && segment != ".."));
        }
    }
}
