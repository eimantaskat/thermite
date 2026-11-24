use std::sync::Arc;
use std::time::Duration;

use http::{HeaderName, Method};

use super::{Allowed, CorsMiddleware};

/// The settings of a [`CorsMiddleware`], checked by [`build`](Self::build); made with [`CorsMiddleware::builder`].
///
/// It starts from Starlette's defaults: no origin allowed, only GET, preflights cached for 10
/// minutes.
#[derive(Debug, Clone)]
pub struct CorsMiddlewareBuilder(CorsMiddleware);

/// A CORS policy that [`CorsMiddlewareBuilder::build`] refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidCors {
    /// Any origin is allowed together with credentials, which would let every site read responses sent with the user's cookies.
    ///
    /// Starlette answers such a request with the request's own origin. Here the origins are
    /// listed instead, or checked by [`allow_origin_fn`](CorsMiddlewareBuilder::allow_origin_fn).
    #[error(
        "a CORS policy allowing any origin cannot allow credentials, since every site could read responses sent with the user's cookies; list the origins instead"
    )]
    AnyOriginWithCredentials,
}

impl CorsMiddlewareBuilder {
    pub(super) fn new() -> Self {
        Self(CorsMiddleware {
            origins: Allowed::Listed(Vec::new()),
            origin_predicate: None,
            methods: Allowed::Listed(vec![Method::GET]),
            headers: Allowed::Listed(Vec::new()),
            credentials: false,
            private_network: false,
            expose_headers: Vec::new(),
            max_age: Duration::from_secs(600),
        })
    }

    /// Allows these origins, such as `https://example.com`; as in Starlette, `"*"` among them allows any.
    #[must_use]
    pub fn allow_origins<Origin: Into<String>>(
        mut self,
        origins: impl IntoIterator<Item = Origin>,
    ) -> Self {
        let origins: Vec<String> = origins.into_iter().map(Into::into).collect();
        self.0.origins = if origins.iter().any(|origin| origin == "*") {
            Allowed::Any
        } else {
            Allowed::Listed(origins)
        };
        self
    }

    /// Also allows any origin for which `predicate` is true, in place of Starlette's `allow_origin_regex`.
    #[must_use]
    pub fn allow_origin_fn(
        mut self,
        predicate: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.0.origin_predicate = Some(Arc::new(predicate));
        self
    }

    /// Allows these methods, in place of only GET.
    #[must_use]
    pub fn allow_methods(mut self, methods: impl IntoIterator<Item = Method>) -> Self {
        self.0.methods = Allowed::Listed(methods.into_iter().collect());
        self
    }

    /// Allows any method, Starlette's `allow_methods=["*"]`.
    #[must_use]
    pub fn allow_any_method(mut self) -> Self {
        self.0.methods = Allowed::Any;
        self
    }

    /// Allows these request headers, besides those a browser always may send.
    #[must_use]
    pub fn allow_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.0.headers = Allowed::Listed(headers.into_iter().collect());
        self
    }

    /// Allows whatever headers a preflight asks for, Starlette's `allow_headers=["*"]`.
    #[must_use]
    pub fn allow_any_header(mut self) -> Self {
        self.0.headers = Allowed::Any;
        self
    }

    /// Lets the browser send cookies and `Authorization` headers.
    ///
    /// With any origin allowed, [`build`](Self::build) refuses it with
    /// [`InvalidCors::AnyOriginWithCredentials`].
    #[must_use]
    pub fn allow_credentials(mut self, allow: bool) -> Self {
        self.0.credentials = allow;
        self
    }

    /// Answers preflights for a request from a public site to a private network.
    #[must_use]
    pub fn allow_private_network(mut self, allow: bool) -> Self {
        self.0.private_network = allow;
        self
    }

    /// Lets the browser's scripts read these response headers.
    #[must_use]
    pub fn expose_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.0.expose_headers = headers.into_iter().collect();
        self
    }

    /// How long a browser may cache a preflight's answer, sent in whole seconds.
    #[must_use]
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.0.max_age = max_age;
        self
    }

    /// The middleware with these settings.
    ///
    /// # Errors
    ///
    /// [`InvalidCors::AnyOriginWithCredentials`] when `"*"` is among the origins and
    /// credentials are allowed.
    pub fn build(self) -> Result<CorsMiddleware, InvalidCors> {
        if self.0.allows_any_origin() && self.0.credentials {
            return Err(InvalidCors::AnyOriginWithCredentials);
        }
        Ok(self.0)
    }
}

impl Default for CorsMiddlewareBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_any_origin_with_credentials() {
        let any_with_credentials = CorsMiddleware::builder()
            .allow_origins(["https://example.com", "*"])
            .allow_credentials(true)
            .build();

        assert!(matches!(
            any_with_credentials,
            Err(InvalidCors::AnyOriginWithCredentials)
        ));
    }

    #[test]
    fn allows_any_origin_without_credentials_and_credentials_for_listed_origins() {
        let any = CorsMiddleware::builder().allow_origins(["*"]).build();
        let listed = CorsMiddleware::builder()
            .allow_origins(["https://example.com"])
            .allow_credentials(true)
            .build();
        let turned_off = CorsMiddleware::builder()
            .allow_origins(["*"])
            .allow_credentials(true)
            .allow_credentials(false)
            .build();

        assert!(any.is_ok());
        assert!(listed.is_ok());
        assert!(turned_off.is_ok());
    }
}
