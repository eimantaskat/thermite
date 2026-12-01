use http::header::LOCATION;
use http::{HeaderValue, StatusCode};

use crate::body::Body;
use crate::handler::Response;
use crate::parse::percent_encode;

// what Starlette's RedirectResponse leaves unquoted, so a URL already encoded stays as it is
const SAFE: &str = ":/%#?=@[]!$&'()*+,;";

/// Starlette's `RedirectResponse`: a `307 Temporary Redirect` to a URL, with an empty body.
///
/// ```
/// use thermite_core::Redirect;
///
/// let response = Redirect::to("/items/a b").into_response();
///
/// assert_eq!(response.status(), 307);
/// assert_eq!(response.headers()["location"], "/items/a%20b");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    status: StatusCode,
    location: HeaderValue,
}

/// Why [`Redirect::try_to_local`] refused a target. The message leaves the target out, since it
/// comes from the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum NotLocal {
    /// A target not starting with `/`: a whole URL such as `https://example.com`, a scheme such
    /// as `javascript:`, a relative path, or nothing.
    #[error("the redirect target is not a path starting with `/`")]
    NotAPath,
    /// A target starting with `//` or `/\`, which browsers read as the name of another host.
    /// `/\` would be encoded as `/%5C`, which stays on this site, but the same text written
    /// into a link would not.
    #[error("the redirect target starts with `//` or `/\\`, which browsers read as another host")]
    AnotherHost,
    /// A target holding a control character, such as a tab or a line break, which browsers drop
    /// before reading a URL, so `/\t/example.com` written into a link leads to `//example.com`.
    /// The redirect would encode it as `%09`, but such a target is never one a page meant.
    #[error("the redirect target holds a control character, which browsers drop")]
    ControlCharacter,
}

impl Redirect {
    /// A redirect to `url`, a path or a whole URL, which is percent-encoded as Starlette does.
    ///
    /// Letters, digits and `_.-~:/%#?=@[]!$&'()*+,;` stay as they are, so an escape already in
    /// the URL is kept; anything else, a space or a non-ASCII letter, becomes `%` and the hex of
    /// its UTF-8 bytes. A URL the request names, such as a `?next=`, goes through
    /// [`Redirect::try_to_local`] instead, so a link can't send the user to another site.
    #[must_use]
    pub fn to(url: impl AsRef<str>) -> Self {
        let location = percent_encode(url.as_ref(), SAFE);
        Self {
            status: StatusCode::TEMPORARY_REDIRECT,
            // what percent_encode leaves is visible ASCII, which a header always holds
            location: HeaderValue::from_str(&location)
                .unwrap_or_else(|_| HeaderValue::from_static("/")),
        }
    }

    /// A redirect to `target` only if it is a path on this site, for a target the request names,
    /// such as a login form's `?next=`; encoded as [`Redirect::to`] encodes it.
    ///
    /// `target` must start with a single `/`. A whole URL, a relative path, `//host` and `/\host`
    /// (which browsers read as another host) are refused, as is a control character anywhere,
    /// which browsers drop before reading a URL. The encoding alone would keep `/\host` and a
    /// control character on this site; they are refused anyway, as no page meant them.
    ///
    /// ```
    /// use thermite_core::{NotLocal, Redirect};
    ///
    /// let next = Redirect::try_to_local("/account?tab=keys")?;
    ///
    /// assert_eq!(next.location(), "/account?tab=keys");
    /// assert_eq!(
    ///     Redirect::try_to_local("//evil.example"),
    ///     Err(NotLocal::AnotherHost)
    /// );
    /// # Ok::<(), NotLocal>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`NotLocal`] when `target` could lead to another site.
    pub fn try_to_local(target: impl AsRef<str>) -> Result<Self, NotLocal> {
        let target = target.as_ref();
        let Some(path) = target.strip_prefix('/') else {
            return Err(NotLocal::NotAPath);
        };
        if path.starts_with(['/', '\\']) {
            return Err(NotLocal::AnotherHost);
        }
        if target.chars().any(|character| character.is_ascii_control()) {
            return Err(NotLocal::ControlCharacter);
        }
        Ok(Self::to(target))
    }

    /// Answers with `status` instead of the 307, such as a `303 See Other` after a form is posted.
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// The `Location` the redirect sends.
    #[must_use]
    pub fn location(&self) -> &HeaderValue {
        &self.location
    }

    /// The response: the status and `Location`, and nothing else.
    #[must_use]
    pub fn into_response(self) -> Response {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = self.status;
        response.headers_mut().insert(LOCATION, self.location);
        response
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn encodes_the_url_as_starlette_does() {
        let redirect = Redirect::to("https://example.com/café x?q=%41&r=a b#frag");

        assert_eq!(
            redirect.location(),
            "https://example.com/caf%C3%A9%20x?q=%41&r=a%20b#frag"
        );
    }

    #[test]
    fn answers_a_307_unless_told_another_status() {
        let temporary = Redirect::to("/a").into_response();
        let see_other = Redirect::to("/a")
            .with_status(StatusCode::SEE_OTHER)
            .into_response();

        assert_eq!(temporary.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(see_other.status(), StatusCode::SEE_OTHER);
        assert_eq!(see_other.headers()[LOCATION], "/a");
        assert_eq!(see_other.body().as_bytes().map(bytes::Bytes::len), Some(0));
    }

    #[test]
    fn redirects_to_a_path_on_this_site() {
        for (target, location) in [
            ("/", "/"),
            ("/account", "/account"),
            ("/a b?next=/c&x=é#top", "/a%20b?next=/c&x=%C3%A9#top"),
            ("/a//b", "/a//b"),
            ("/a\\b", "/a%5Cb"),
            ("/%2F%2Fexample.com", "/%2F%2Fexample.com"),
            ("/https://example.com", "/https://example.com"),
            ("/?x", "/?x"),
            ("/#x", "/#x"),
            ("/\u{ff0f}example.com", "/%EF%BC%8Fexample.com"),
            ("/\u{2028}/example.com", "/%E2%80%A8/example.com"),
            ("/\u{a0}/example.com", "/%C2%A0/example.com"),
            ("/%5Cexample.com", "/%5Cexample.com"),
            ("/@example.com", "/@example.com"),
            ("/..//example.com", "/..//example.com"),
        ] {
            assert_eq!(
                Redirect::try_to_local(target).map(|redirect| redirect.location().clone()),
                Ok(HeaderValue::from_static(location)),
                "{target:?}"
            );
        }
    }

    #[test]
    fn refuses_a_target_that_is_not_a_path() {
        for target in [
            "",
            "account",
            "./account",
            "../account",
            "?next=/",
            "#top",
            "https://example.com/",
            "http:/example.com",
            "javascript:alert(1)",
            "data:text/html,x",
            " /account",
            "\t/account",
            "\\\\example.com",
            "\\/example.com",
        ] {
            assert_eq!(
                Redirect::try_to_local(target),
                Err(NotLocal::NotAPath),
                "{target:?}"
            );
        }
    }

    #[test]
    fn refuses_a_target_browsers_read_as_another_host() {
        for target in [
            "//example.com",
            "//example.com/account",
            "///example.com",
            "/\\example.com",
            "/\\/example.com",
            "//",
        ] {
            assert_eq!(
                Redirect::try_to_local(target),
                Err(NotLocal::AnotherHost),
                "{target:?}"
            );
        }
    }

    #[test]
    fn refuses_a_control_character_anywhere() {
        for target in [
            "/\t/example.com",
            "/\n/example.com",
            "/\r/example.com",
            "/account\0",
            "/account?x=\u{7f}",
            "/a\u{1b}b",
        ] {
            assert_eq!(
                Redirect::try_to_local(target),
                Err(NotLocal::ControlCharacter),
                "{target:?}"
            );
        }
    }

    #[test]
    fn says_why_without_the_target() {
        assert_eq!(
            NotLocal::NotAPath.to_string(),
            "the redirect target is not a path starting with `/`"
        );
        assert_eq!(
            NotLocal::AnotherHost.to_string(),
            "the redirect target starts with `//` or `/\\`, which browsers read as another host"
        );
        assert_eq!(
            NotLocal::ControlCharacter.to_string(),
            "the redirect target holds a control character, which browsers drop"
        );
    }

    proptest! {
        #[test]
        fn any_url_makes_a_location_header(url in any::<String>()) {
            prop_assert!(HeaderValue::from_str(&percent_encode(&url, SAFE)).is_ok());
        }

        #[test]
        fn a_local_redirect_stays_on_this_site(
            target in prop_oneof![
                any::<String>(),
                "/[/\\\\\t\n %:@.a-z\u{ff0f}\u{2028}\u{a0}]{0,8}",
            ],
        ) {
            if let Ok(redirect) = Redirect::try_to_local(&target) {
                let location = redirect.location().as_bytes();
                prop_assert_eq!(location.first(), Some(&b'/'));
                prop_assert!(!matches!(location.get(1), Some(b'/' | b'\\')));
                prop_assert!(!location.iter().any(u8::is_ascii_control));
            }
        }

        #[test]
        fn a_path_of_safe_characters_is_kept(rest in "[A-Za-z0-9_.~-][A-Za-z0-9_.~/?=&#-]*") {
            let target = format!("/{rest}");
            let redirect = Redirect::try_to_local(&target);
            prop_assert_eq!(
                redirect.map(|redirect| redirect.location().clone()),
                Ok(HeaderValue::from_str(&target)?)
            );
        }
    }
}
