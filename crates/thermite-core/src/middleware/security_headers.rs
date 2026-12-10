mod content_security_policy;

use http::header::{
    CONTENT_SECURITY_POLICY, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use http::{HeaderMap, HeaderName, HeaderValue};

use super::{Middleware, Next};
use crate::handler::{Request, Response};

pub use content_security_policy::{ContentSecurityPolicy, InvalidContentSecurityPolicy};

/// Adds headers that tell a browser to treat responses more strictly: `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` and a `Content-Security-Policy` that lets a page load nothing, by default.
///
/// A header the response already has is kept, so a route can
/// answer with its own value, such as `X-Frame-Options: SAMEORIGIN` for a page meant to be
/// framed. Each header can be changed, or turned off with `None` or `false`. Added after the
/// other middleware, it runs first and so reaches every answer they and the app give. Answers
/// the server gives by itself don't pass through it: a 413 for a body past its limit, a 408 or
/// 503 when a timeout runs out, or the 500 for a handler that panicked. It sends no
/// `Strict-Transport-Security`, which [`HttpsRedirectMiddleware::hsts`](crate::HttpsRedirectMiddleware::hsts) does.
/// The docs pages send their own `Content-Security-Policy`, which it keeps. The default policy
/// has no `frame-ancestors`, which a browser would follow over `X-Frame-Options`, so framing is
/// left to [`frame_options`](Self::frame_options).
///
/// ```
/// use thermite_core::{
///     ContentSecurityPolicy, FrameOptions, InvalidContentSecurityPolicy, ReferrerPolicy,
///     SecurityHeadersMiddleware,
/// };
///
/// let middleware = SecurityHeadersMiddleware::new()
///     .frame_options(Some(FrameOptions::SameOrigin))
///     .referrer_policy(Some(ReferrerPolicy::StrictOriginWhenCrossOrigin))
///     .content_security_policy(Some(ContentSecurityPolicy::new("default-src 'self'")?));
/// # Ok::<(), InvalidContentSecurityPolicy>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityHeadersMiddleware {
    content_type_options: bool,
    frame_options: Option<FrameOptions>,
    referrer_policy: Option<ReferrerPolicy>,
    content_security_policy: Option<ContentSecurityPolicy>,
}

impl SecurityHeadersMiddleware {
    /// Sends `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` and `Content-Security-Policy: default-src 'none'; base-uri 'none'; form-action 'none'`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            content_type_options: true,
            frame_options: Some(FrameOptions::Deny),
            referrer_policy: Some(ReferrerPolicy::NoReferrer),
            content_security_policy: Some(ContentSecurityPolicy::default()),
        }
    }

    /// Whether `X-Content-Type-Options: nosniff` is sent, so a browser uses the `Content-Type` as given instead of guessing one; `true` by default.
    #[must_use]
    pub fn content_type_options(mut self, nosniff: bool) -> Self {
        self.content_type_options = nosniff;
        self
    }

    /// The `X-Frame-Options` sent, which says which pages may show a response in a frame; `DENY` by default, and `None` sends none.
    #[must_use]
    pub fn frame_options(mut self, frame_options: Option<FrameOptions>) -> Self {
        self.frame_options = frame_options;
        self
    }

    /// The `Referrer-Policy` sent, which says how much of a page's URL a browser passes on when it leaves the page; `no-referrer` by default, and `None` sends none.
    #[must_use]
    pub fn referrer_policy(mut self, policy: Option<ReferrerPolicy>) -> Self {
        self.referrer_policy = policy;
        self
    }

    /// The `Content-Security-Policy` sent, which says what a page may load, run and send; `default-src 'none'; base-uri 'none'; form-action 'none'` by default, so a page loads nothing, and `None` sends none.
    ///
    /// An app serving its own pages gives the policy they need, such as `default-src 'self'`.
    #[must_use]
    pub fn content_security_policy(mut self, policy: Option<ContentSecurityPolicy>) -> Self {
        self.content_security_policy = policy;
        self
    }

    fn add_to(&self, headers: &mut HeaderMap) {
        let fixed = |value: &'static str| HeaderValue::from_static(value);
        let nosniff = self.content_type_options.then(|| fixed("nosniff"));
        for (name, value) in [
            (X_CONTENT_TYPE_OPTIONS, nosniff),
            (
                X_FRAME_OPTIONS,
                self.frame_options.map(|options| fixed(options.as_str())),
            ),
            (
                REFERRER_POLICY,
                self.referrer_policy.map(|policy| fixed(policy.as_str())),
            ),
            (
                CONTENT_SECURITY_POLICY,
                self.content_security_policy
                    .as_ref()
                    .map(ContentSecurityPolicy::to_header_value),
            ),
        ] {
            add_missing(headers, name, value);
        }
    }
}

impl Default for SecurityHeadersMiddleware {
    fn default() -> Self {
        Self::new()
    }
}

impl Middleware for SecurityHeadersMiddleware {
    async fn call(&self, request: Request, next: Next) -> Response {
        let mut response = next.run(request).await;
        self.add_to(response.headers_mut());
        response
    }
}

fn add_missing(headers: &mut HeaderMap, name: HeaderName, value: Option<HeaderValue>) {
    if let Some(value) = value {
        headers.entry(name).or_insert(value);
    }
}

/// A value of `X-Frame-Options`, for [`SecurityHeadersMiddleware::frame_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FrameOptions {
    /// `DENY`: no page may frame the response.
    Deny,
    /// `SAMEORIGIN`: only pages of the same origin may frame it.
    SameOrigin,
}

impl FrameOptions {
    /// The header value, such as `DENY`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "DENY",
            Self::SameOrigin => "SAMEORIGIN",
        }
    }
}

/// A value of `Referrer-Policy`, as the Referrer Policy specification names them, for [`SecurityHeadersMiddleware::referrer_policy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReferrerPolicy {
    /// `no-referrer`: no `Referer` is sent.
    NoReferrer,
    /// `no-referrer-when-downgrade`: the whole URL, except from `https` to `http`.
    NoReferrerWhenDowngrade,
    /// `origin`: only the origin, everywhere.
    Origin,
    /// `origin-when-cross-origin`: the whole URL within the origin, only the origin elsewhere.
    OriginWhenCrossOrigin,
    /// `same-origin`: the whole URL within the origin, nothing elsewhere.
    SameOrigin,
    /// `strict-origin`: only the origin, and nothing from `https` to `http`.
    StrictOrigin,
    /// `strict-origin-when-cross-origin`: the browsers' default, the whole URL within the origin, only the origin elsewhere, and nothing from `https` to `http`.
    StrictOriginWhenCrossOrigin,
    /// `unsafe-url`: the whole URL, everywhere, even from `https` to `http`.
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// The header value, such as `no-referrer`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::Origin => "origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::SameOrigin => "same-origin",
            Self::StrictOrigin => "strict-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(middleware: &SecurityHeadersMiddleware, existing: HeaderMap) -> HeaderMap {
        let mut headers = existing;
        middleware.add_to(&mut headers);
        headers
    }

    #[test]
    fn adds_nosniff_deny_no_referrer_and_a_policy_loading_nothing_by_default() {
        let headers = headers(&SecurityHeadersMiddleware::default(), HeaderMap::new());

        assert_eq!(headers.len(), 4);
        assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");
        assert_eq!(
            headers[CONTENT_SECURITY_POLICY],
            "default-src 'none'; base-uri 'none'; form-action 'none'"
        );
    }

    #[test]
    fn keeps_the_value_a_response_already_has() {
        let mut existing = HeaderMap::new();
        existing.insert(X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
        existing.insert(REFERRER_POLICY, HeaderValue::from_static("origin"));
        existing.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'"),
        );

        let headers = headers(&SecurityHeadersMiddleware::new(), existing);

        assert_eq!(headers.len(), 4);
        assert_eq!(headers[X_FRAME_OPTIONS], "SAMEORIGIN");
        assert_eq!(headers[REFERRER_POLICY], "origin");
        assert_eq!(headers[CONTENT_SECURITY_POLICY], "default-src 'self'");
        assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff");
    }

    #[test]
    fn sends_the_values_it_is_given() {
        let middleware = SecurityHeadersMiddleware::new()
            .frame_options(Some(FrameOptions::SameOrigin))
            .referrer_policy(Some(ReferrerPolicy::StrictOriginWhenCrossOrigin))
            .content_security_policy(ContentSecurityPolicy::new("img-src 'self'").ok());

        let headers = headers(&middleware, HeaderMap::new());

        assert_eq!(headers[X_FRAME_OPTIONS], "SAMEORIGIN");
        assert_eq!(headers[REFERRER_POLICY], "strict-origin-when-cross-origin");
        assert_eq!(headers[CONTENT_SECURITY_POLICY], "img-src 'self'");
    }

    #[test]
    fn sends_nothing_for_the_headers_turned_off() {
        let middleware = SecurityHeadersMiddleware::new()
            .content_type_options(false)
            .frame_options(None)
            .referrer_policy(None)
            .content_security_policy(None);

        assert!(headers(&middleware, HeaderMap::new()).is_empty());
    }

    #[test]
    fn each_value_is_written_as_the_specifications_spell_it() {
        assert_eq!(FrameOptions::Deny.as_str(), "DENY");
        assert_eq!(FrameOptions::SameOrigin.as_str(), "SAMEORIGIN");
        let policies = [
            (ReferrerPolicy::NoReferrer, "no-referrer"),
            (
                ReferrerPolicy::NoReferrerWhenDowngrade,
                "no-referrer-when-downgrade",
            ),
            (ReferrerPolicy::Origin, "origin"),
            (
                ReferrerPolicy::OriginWhenCrossOrigin,
                "origin-when-cross-origin",
            ),
            (ReferrerPolicy::SameOrigin, "same-origin"),
            (ReferrerPolicy::StrictOrigin, "strict-origin"),
            (
                ReferrerPolicy::StrictOriginWhenCrossOrigin,
                "strict-origin-when-cross-origin",
            ),
            (ReferrerPolicy::UnsafeUrl, "unsafe-url"),
        ];
        for (policy, expected) in policies {
            assert_eq!(policy.as_str(), expected);
        }
    }
}
