use std::time::{Duration, SystemTime};

use http::HeaderMap;
use http::header::SET_COOKIE;

use super::test_cookie::CheckedCookie;
use super::test_url::TestUrl;

// the cookies responses set, sent back as a browser would, following RFC 6265's storage model
#[derive(Debug, Default)]
pub(super) struct CookieJar {
    cookies: Vec<StoredCookie>,
    // counts cookies as they are stored, so equal paths go out in the order they were first set
    stored: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredCookie {
    name: String,
    value: String,
    domain: Domain,
    path: String,
    secure: bool,
    expires: Option<SystemTime>,
    created: u64,
    updated: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Domain {
    // set by the test without a domain, sent to every host
    Any,
    // no Domain attribute: only the host that set it
    Host(String),
    // the host named and its subdomains
    Suffix(String),
}

impl Domain {
    fn matches(&self, host: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Host(domain) => host == domain,
            Self::Suffix(domain) => domain_matches(host, domain),
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Any => None,
            Self::Host(domain) | Self::Suffix(domain) => Some(domain),
        }
    }

    // whether some host is sent both, so a cookie of one replaces that of the other
    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Any, _) | (_, Self::Any) => true,
            (Self::Host(host), domain) | (domain, Self::Host(host)) => domain.matches(host),
            (Self::Suffix(left), Self::Suffix(right)) => {
                domain_matches(left, right) || domain_matches(right, left)
            }
        }
    }
}

impl CookieJar {
    pub(super) fn store(&mut self, url: &TestUrl, headers: &HeaderMap, now: SystemTime) {
        for header in headers.get_all(SET_COOKIE) {
            if let Some(cookie) = header
                .to_str()
                .ok()
                .and_then(|header| parse(header, url, now))
                .filter(|cookie| url.secure || !self.shadows(cookie, now))
            {
                self.insert(cookie, now);
            }
        }
    }

    // RFC 6265bis: a page over plain HTTP may not overwrite, nor delete, a Secure cookie it would shadow
    fn shadows(&self, cookie: &Parsed, now: SystemTime) -> bool {
        let Some(domain) = cookie.domain.name() else {
            return false;
        };
        self.cookies.iter().any(|stored| {
            stored.secure
                && !stored.expired(now)
                && stored.name == cookie.name
                && stored.domain.name().is_some_and(|stored_domain| {
                    domain_matches(stored_domain, domain) || domain_matches(domain, stored_domain)
                })
                && path_matches(&cookie.path, &stored.path)
        })
    }

    pub(super) fn set(&mut self, cookie: CheckedCookie) {
        self.insert(
            Parsed {
                name: cookie.name,
                value: cookie.value,
                domain: cookie.domain.map_or(Domain::Any, Domain::Suffix),
                path: cookie.path,
                secure: false,
                expires: None,
            },
            SystemTime::UNIX_EPOCH,
        );
    }

    pub(super) fn get(&self, name: &str, now: SystemTime) -> Option<&str> {
        self.cookies
            .iter()
            .filter(|cookie| cookie.name == name && !cookie.expired(now))
            .max_by_key(|cookie| cookie.updated)
            .map(|cookie| cookie.value.as_str())
    }

    pub(super) fn clear(&mut self) {
        self.cookies.clear();
    }

    // the Cookie header for a request to `url`, longer paths first, as RFC 6265 orders them
    pub(super) fn header_for(&mut self, url: &TestUrl, now: SystemTime) -> Option<String> {
        self.cookies.retain(|cookie| !cookie.expired(now));
        let host = url.host();
        let path = url.path();
        let mut sent: Vec<&StoredCookie> = self
            .cookies
            .iter()
            .filter(|cookie| {
                cookie.domain.matches(&host)
                    && path_matches(path, &cookie.path)
                    && (url.secure || !cookie.secure)
            })
            .collect();
        sent.sort_by(|left, right| {
            right
                .path
                .len()
                .cmp(&left.path.len())
                .then(left.created.cmp(&right.created))
        });
        let pairs: Vec<String> = sent
            .iter()
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    fn insert(&mut self, cookie: Parsed, now: SystemTime) {
        self.stored += 1;
        // the core refuses a cookie sent twice, so no host may be sent two with one name and path
        let mut created = self.stored;
        self.cookies.retain(|stored| {
            let replaced = stored.name == cookie.name
                && stored.path == cookie.path
                && stored.domain.overlaps(&cookie.domain);
            if replaced {
                created = created.min(stored.created);
            }
            !replaced
        });
        let stored = StoredCookie {
            name: cookie.name,
            value: cookie.value,
            domain: cookie.domain,
            path: cookie.path,
            secure: cookie.secure,
            expires: cookie.expires,
            created,
            updated: self.stored,
        };
        // an expired cookie only removes the one it names, which is how a response deletes a cookie
        if !stored.expired(now) {
            self.cookies.push(stored);
        }
    }
}

impl StoredCookie {
    fn expired(&self, now: SystemTime) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }
}

struct Parsed {
    name: String,
    value: String,
    domain: Domain,
    path: String,
    secure: bool,
    expires: Option<SystemTime>,
}

// RFC 6265's parsing of one Set-Cookie header, None for one a browser ignores
fn parse(header: &str, url: &TestUrl, now: SystemTime) -> Option<Parsed> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut domain = None;
    let mut path = None;
    let mut secure = false;
    let mut expires = None;
    let mut max_age = None;
    for attribute in parts {
        let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "expires" => {
                if let Ok(time) = httpdate::parse_http_date(value) {
                    expires = Some(time);
                }
            }
            "max-age" => max_age = parse_max_age(value, now).or(max_age),
            "domain" if !value.is_empty() => {
                let value = value.strip_prefix('.').unwrap_or(value);
                domain = Some(value.to_ascii_lowercase());
            }
            "path" => path = value.starts_with('/').then(|| value.to_owned()),
            "secure" => secure = true,
            _ => {}
        }
    }
    // RFC 6265bis: a page over plain HTTP may not set a Secure cookie
    if secure && !url.secure {
        return None;
    }
    // RFC 6265bis's prefixes, matched whatever their case
    let prefixed = |prefix: &str| {
        name.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    if prefixed("__secure-") && !secure {
        return None;
    }
    if prefixed("__host-") && !(secure && domain.is_none() && path.as_deref() == Some("/")) {
        return None;
    }
    let host = url.host();
    let domain = match domain {
        Some(domain) if domain_matches(&host, &domain) => Domain::Suffix(domain),
        Some(_) => return None,
        None => Domain::Host(host),
    };
    Some(Parsed {
        name: name.to_owned(),
        value: value.trim().to_owned(),
        domain,
        path: path.unwrap_or_else(|| default_path(url.path())),
        secure,
        expires: max_age.or(expires),
    })
}

// a number of seconds, zero or less meaning already expired; None for one a browser ignores
fn parse_max_age(value: &str, now: SystemTime) -> Option<SystemTime> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if value.starts_with('-') {
        return Some(SystemTime::UNIX_EPOCH);
    }
    // one too far ahead for the clock is left out, as good as never expiring
    match digits.parse::<u64>().ok()? {
        0 => Some(SystemTime::UNIX_EPOCH),
        seconds => now.checked_add(Duration::from_secs(seconds)),
    }
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host
            .strip_suffix(domain)
            .is_some_and(|subdomain| subdomain.ends_with('.'))
            && host.parse::<std::net::IpAddr>().is_err())
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    request_path == cookie_path
        || request_path
            .strip_prefix(cookie_path)
            .is_some_and(|rest| cookie_path.ends_with('/') || rest.starts_with('/'))
}

// the directory of the path that set the cookie, as RFC 6265 defaults it
fn default_path(request_path: &str) -> String {
    match request_path.rsplit_once('/') {
        Some((directory, _)) if !directory.is_empty() => directory.to_owned(),
        _ => "/".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::HeaderValue;
    use proptest::prelude::*;

    use super::*;
    use crate::test_client::test_cookie::TestCookie;
    use crate::test_client::test_url::BaseUrl;

    const NOW: Duration = Duration::from_secs(1_600_000_000);

    fn at(seconds_after: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + NOW + Duration::from_secs(seconds_after)
    }

    fn url(target: &str) -> TestUrl {
        BaseUrl::default().join(target).unwrap_or_else(|| TestUrl {
            secure: false,
            authority: http::uri::Authority::from_static("invalid"),
            path_and_query: String::new(),
        })
    }

    fn jar_after(target: &str, set_cookies: &[&'static str]) -> CookieJar {
        let mut headers = HeaderMap::new();
        for set_cookie in set_cookies {
            headers.append(SET_COOKIE, HeaderValue::from_static(set_cookie));
        }
        let mut jar = CookieJar::default();
        jar.store(&url(target), &headers, at(0));
        jar
    }

    fn sent(jar: &mut CookieJar, target: &str, now: SystemTime) -> String {
        jar.header_for(&url(target), now)
            .unwrap_or_else(|| "none".to_owned())
    }

    #[test]
    fn ignores_a_secure_cookie_set_over_plain_http_as_a_browser_does() {
        let mut plain = jar_after("http://testserver/", &["kept=1", "dropped=2; Secure"]);
        let mut secure = jar_after("/", &["kept=1", "held=2; Secure"]);

        assert_eq!(sent(&mut plain, "/", at(0)), "kept=1");
        assert_eq!(sent(&mut secure, "/", at(0)), "kept=1; held=2");
    }

    fn store(jar: &mut CookieJar, target: &str, set_cookie: &'static str) {
        jar.store(
            &url(target),
            &HeaderMap::from_iter([(SET_COOKIE, HeaderValue::from_static(set_cookie))]),
            at(0),
        );
    }

    #[test]
    fn a_plain_http_response_does_not_overwrite_or_delete_a_secure_cookie() {
        let mut jar = jar_after("/", &["session=secret; Secure", "other=1; Secure"]);
        store(&mut jar, "http://testserver/", "session=forged");
        store(&mut jar, "http://testserver/a", "session=below; Path=/a/b");
        store(&mut jar, "http://sub.testserver/", "session=sub");
        store(&mut jar, "http://testserver/", "other=; Max-Age=0");

        assert_eq!(sent(&mut jar, "/a/b", at(0)), "session=secret; other=1");
        assert_eq!(jar.get("session", at(0)), Some("secret"));
    }

    #[test]
    fn an_expired_secure_cookie_shadows_nothing() {
        let mut jar = jar_after("/", &["session=secret; Secure; Max-Age=1"]);
        jar.store(
            &url("http://testserver/"),
            &HeaderMap::from_iter([(SET_COOKIE, HeaderValue::from_static("session=plain"))]),
            at(5),
        );

        assert_eq!(sent(&mut jar, "http://testserver/", at(5)), "session=plain");
    }

    #[test]
    fn a_host_prefix_needs_the_path_attribute_even_from_the_root() {
        let mut jar = jar_after("/", &["__Host-x=1; Secure", "__Host-y=2; Secure; Path=/"]);

        assert_eq!(sent(&mut jar, "/", at(0)), "__Host-y=2");
    }

    #[test]
    fn a_cookie_the_test_sets_neither_shadows_nor_is_shadowed() {
        let mut jar = CookieJar::default();
        jar.set(checked(TestCookie::new("session", "set")));
        jar.cookies[0].secure = true;
        let from_test = Parsed {
            name: "session".to_owned(),
            value: "again".to_owned(),
            domain: Domain::Any,
            path: "/".to_owned(),
            secure: false,
            expires: None,
        };
        let from_response = Parsed {
            domain: Domain::Host("testserver".to_owned()),
            ..from_test
        };

        assert!(!jar.shadows(&from_response, at(0)));
        assert!(!jar.shadows(
            &Parsed {
                domain: Domain::Any,
                ..from_response
            },
            at(0)
        ));
    }

    #[test]
    fn a_plain_http_response_still_sets_a_cookie_no_secure_one_shadows() {
        let mut jar = jar_after("/", &["deep=secret; Secure; Path=/a", "kept=1"]);
        store(&mut jar, "http://testserver/", "deep=plain; Path=/");
        store(&mut jar, "http://testserver/", "kept=2");
        store(&mut jar, "http://elsewhere/", "deep=other");
        store(&mut jar, "/", "kept=3; Secure");

        assert_eq!(sent(&mut jar, "http://testserver/", at(0)), "deep=plain");
        assert_eq!(
            sent(&mut jar, "/a", at(0)),
            "deep=secret; kept=3; deep=plain"
        );
        assert_eq!(sent(&mut jar, "http://elsewhere/", at(0)), "deep=other");
    }

    #[test]
    fn ignores_a_prefixed_cookie_without_what_its_prefix_needs() {
        let mut jar = jar_after(
            "/dir/page",
            &[
                "__Secure-plain=1",
                "__secure-kept=2; Secure; Path=/",
                "__Host-domain=3; Secure; Path=/; Domain=testserver",
                "__Host-path=4; Secure; Path=/dir",
                "__Host-nopath=5; Secure",
                "__host-insecure=6; Path=/",
                "__HOST-kept=7; Secure; Path=/",
            ],
        );

        assert_eq!(
            sent(&mut jar, "/dir/page", at(0)),
            "__secure-kept=2; __HOST-kept=7"
        );
    }

    #[test]
    fn ignores_a_cookie_without_a_name_or_an_equals_sign() {
        let mut jar = jar_after("/", &["malformed", "=no-name", " spaced = v ; Path = /"]);

        assert_eq!(sent(&mut jar, "/", at(0)), "spaced=v");
    }

    #[test]
    fn defaults_the_path_to_the_directory_of_the_request() {
        let mut jar = jar_after(
            "/dir/page",
            &["nopath=1", "badpath=2; Path=nope", "top=3; Path=/"],
        );

        assert_eq!(
            sent(&mut jar, "/dir/other", at(0)),
            "nopath=1; badpath=2; top=3"
        );
        assert_eq!(sent(&mut jar, "/", at(0)), "top=3");
        assert_eq!(sent(&mut jar, "/director", at(0)), "top=3");
    }

    #[test]
    fn a_directory_path_matches_only_below_it() {
        let mut jar = jar_after("/", &["a=1; Path=/a", "slash=2; Path=/a/"]);

        assert_eq!(sent(&mut jar, "/a", at(0)), "a=1");
        assert_eq!(sent(&mut jar, "/a/b", at(0)), "slash=2; a=1");
        assert_eq!(sent(&mut jar, "/ab", at(0)), "none");
    }

    #[test]
    fn expires_by_max_age_before_expires() {
        let mut jar = jar_after(
            "/",
            &[
                "short=1; Max-Age=10",
                "max-wins=2; Max-Age=100; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
                "zero=3; Max-Age=0; Expires=Wed, 21 Oct 2099 07:28:00 GMT",
                "negative=4; Max-Age=-5",
                "unread=5; Max-Age=abc",
                "past=6; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
                "future=7; Expires=Wed, 21 Oct 2099 07:28:00 GMT",
                "unparsed=8; Expires=someday",
                "forever=9; Max-Age=99999999999999999999999",
            ],
        );

        assert_eq!(
            sent(&mut jar, "/", at(5)),
            "short=1; max-wins=2; unread=5; future=7; unparsed=8; forever=9"
        );
        assert_eq!(
            sent(&mut jar, "/", at(50)),
            "max-wins=2; unread=5; future=7; unparsed=8; forever=9"
        );
    }

    #[test]
    fn keeps_a_domain_cookie_for_subdomains_and_refuses_another_domain() {
        let mut headers = HeaderMap::new();
        for set_cookie in [
            "parent=1; Domain=.Example.com",
            "host=2",
            "other=3; Domain=example.org",
            "empty=4; Domain=",
        ] {
            headers.append(SET_COOKIE, HeaderValue::from_static(set_cookie));
        }
        let mut jar = CookieJar::default();
        let api = url("http://api.example.com/");
        jar.store(&api, &headers, at(0));

        assert_eq!(
            sent(&mut jar, "http://api.example.com/", at(0)),
            "parent=1; host=2; empty=4"
        );
        assert_eq!(sent(&mut jar, "http://www.example.com/", at(0)), "parent=1");
        assert_eq!(sent(&mut jar, "http://example.com/", at(0)), "parent=1");
        assert_eq!(sent(&mut jar, "http://badexample.com/", at(0)), "none");
    }

    #[test]
    fn an_ip_address_matches_only_itself() {
        assert!(domain_matches("127.0.0.1", "127.0.0.1"));
        assert!(!domain_matches("10.0.0.1", "0.0.1"));
        assert!(domain_matches("a.example.com", "example.com"));
    }

    #[test]
    fn a_cookie_set_again_replaces_its_value_but_keeps_its_place() {
        let mut jar = jar_after("/", &["first=1", "second=2"]);
        jar.store(
            &url("/"),
            &HeaderMap::from_iter([(SET_COOKIE, HeaderValue::from_static("first=3"))]),
            at(0),
        );

        assert_eq!(sent(&mut jar, "/", at(0)), "first=3; second=2");
        assert_eq!(jar.get("first", at(0)), Some("3"));
    }

    #[test]
    fn get_gives_the_cookie_set_last_of_those_with_the_name() {
        let mut jar = jar_after("/", &["same=1", "same=2; Path=/x"]);
        jar.set(checked(TestCookie::new("same", "3")));

        assert_eq!(jar.get("same", at(0)), Some("3"));
        assert_eq!(sent(&mut jar, "/x", at(0)), "same=2; same=3");
        assert_eq!(jar.get("missing", at(0)), None);
    }

    fn checked(cookie: TestCookie) -> CheckedCookie {
        cookie.into_checked().unwrap()
    }

    #[test]
    fn a_cookie_the_test_sets_with_a_domain_and_path_goes_only_where_they_match() {
        let mut jar = CookieJar::default();
        jar.set(checked(
            TestCookie::new("admin", "1")
                .domain("example.com")
                .path("/admin"),
        ));
        jar.set(checked(TestCookie::new("everywhere", "2")));

        for (target, expected) in [
            (
                "https://api.example.com/admin/users",
                "admin=1; everywhere=2",
            ),
            ("https://example.com/admin", "admin=1; everywhere=2"),
            ("https://example.com/administer", "everywhere=2"),
            ("https://other.com/admin", "everywhere=2"),
            ("https://notexample.com/admin", "everywhere=2"),
        ] {
            assert_eq!(sent(&mut jar, target, at(0)), expected, "{target}");
        }
    }

    #[test]
    fn a_cookie_the_test_sets_replaces_one_a_response_set_for_the_same_domain_and_path() {
        let mut jar = jar_after("https://example.com/", &["session=old; Domain=example.com"]);
        jar.set(checked(
            TestCookie::new("session", "new").domain("example.com"),
        ));

        assert_eq!(sent(&mut jar, "https://example.com/", at(0)), "session=new");
    }

    #[test]
    fn a_cookie_without_a_domain_and_one_a_response_set_replace_each_other() {
        let mut jar = jar_after("https://example.com/", &["session=alice", "theme=dark"]);
        jar.set(checked(TestCookie::new("session", "bob")));
        let by_test = sent(&mut jar, "https://example.com/", at(0));
        jar.store(
            &url("https://example.com/"),
            &HeaderMap::from_iter([(SET_COOKIE, HeaderValue::from_static("session=carol"))]),
            at(0),
        );

        assert_eq!(by_test, "session=bob; theme=dark");
        assert_eq!(
            sent(&mut jar, "https://example.com/", at(0)),
            "session=carol; theme=dark"
        );
        assert_eq!(sent(&mut jar, "https://other.com/", at(0)), "none");
    }

    #[test]
    fn a_cookie_replaces_only_those_sent_to_a_host_it_is_sent_to() {
        let host = |name: &str| Domain::Host(name.to_owned());
        let suffix = |name: &str| Domain::Suffix(name.to_owned());

        for (left, right, expected) in [
            (Domain::Any, host("a.com"), true),
            (suffix("a.com"), Domain::Any, true),
            (host("a.com"), host("a.com"), true),
            (host("a.com"), host("b.com"), false),
            (host("x.a.com"), suffix("a.com"), true),
            (suffix("a.com"), host("b.com"), false),
            (suffix("x.a.com"), suffix("a.com"), true),
            (suffix("a.com"), suffix("x.a.com"), true),
            (suffix("a.com"), suffix("b.com"), false),
        ] {
            assert_eq!(left.overlaps(&right), expected, "{left:?} {right:?}");
        }
    }

    fn domain_strategy() -> impl Strategy<Value = Domain> {
        let names = prop::sample::select(vec!["a.com", "x.a.com", "b.com"]);
        prop_oneof![
            Just(Domain::Any),
            names.clone().prop_map(|name| Domain::Host(name.to_owned())),
            names.prop_map(|name| Domain::Suffix(name.to_owned())),
        ]
    }

    proptest! {
        #[test]
        fn never_sends_two_cookies_with_one_name_and_path_nor_lets_plain_http_drop_a_secure_one(
            cookies in prop::collection::vec(
                (
                    domain_strategy(),
                    prop::sample::select(vec!["/", "/x"]),
                    any::<bool>(),
                    any::<bool>(),
                ),
                0..12,
            ),
        ) {
            let mut jar = CookieJar::default();
            for (domain, path, secure, over_https) in cookies {
                // a domain-less cookie is the test's own, which is never Secure and never shadowed
                let from_response = domain != Domain::Any;
                let cookie = Parsed {
                    name: "session".to_owned(),
                    value: "v".to_owned(),
                    domain,
                    path: path.to_owned(),
                    secure: secure && from_response,
                    expires: None,
                };
                let plain = from_response && !over_https;
                if plain && (cookie.secure || jar.shadows(&cookie, at(0))) {
                    continue;
                }
                let secure_before = jar.cookies.iter().filter(|stored| stored.secure).count();
                jar.insert(cookie, at(0));
                let secure_after = jar.cookies.iter().filter(|stored| stored.secure).count();
                prop_assert!(!plain || secure_after >= secure_before);
            }

            for host in ["a.com", "x.a.com", "b.com", "c.com"] {
                let mut paths: Vec<&str> = jar
                    .cookies
                    .iter()
                    .filter(|cookie| cookie.domain.matches(host))
                    .map(|cookie| cookie.path.as_str())
                    .collect();
                let sent = paths.len();
                paths.sort_unstable();
                paths.dedup();
                prop_assert_eq!(paths.len(), sent, "{}", host);
            }
        }
    }

    proptest! {
        #[test]
        fn a_cookie_path_matches_itself_and_what_lies_below_it(
            cookie_path in "(/[a-z]{1,3}){0,3}/?",
            below in "[a-z/]{0,6}",
        ) {
            let cookie_path = if cookie_path.is_empty() { "/".to_owned() } else { cookie_path };
            let joined = format!("{}/{below}", cookie_path.trim_end_matches('/'));
            let sibling = format!("{}x", cookie_path.trim_end_matches('/'));

            prop_assert!(path_matches(&cookie_path, &cookie_path));
            prop_assert!(path_matches(&joined, &cookie_path));
            prop_assert!(cookie_path == "/" || !path_matches(&sibling, &cookie_path));
        }
    }
}
