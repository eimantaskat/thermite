/// Where an app serves its OpenAPI document and, with the `docs-ui` feature, the Swagger UI and ReDoc pages that read it.
///
/// An app serves none of them until it is given these paths. [`DocsPaths::new`] serves the
/// document at `/openapi.json`, as FastAPI does, and each page is served only when named, so a
/// crate turning on `docs-ui` elsewhere in the build adds no page to an app.
///
/// ```
/// use thermite_core::DocsPaths;
///
/// let paths = DocsPaths::new().openapi("/api/openapi.json");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsPaths {
    pub(super) openapi: String,
    #[cfg(feature = "docs-ui")]
    pub(super) swagger_ui: Option<String>,
    #[cfg(feature = "docs-ui")]
    pub(super) redoc: Option<String>,
}

impl Default for DocsPaths {
    fn default() -> Self {
        Self {
            openapi: "/openapi.json".to_owned(),
            #[cfg(feature = "docs-ui")]
            swagger_ui: None,
            #[cfg(feature = "docs-ui")]
            redoc: None,
        }
    }
}

impl DocsPaths {
    /// The document at `/openapi.json`, and no docs page.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Serves the document at `path` in place of `/openapi.json`, like FastAPI's `openapi_url`.
    #[must_use]
    pub fn openapi(mut self, path: impl Into<String>) -> Self {
        self.openapi = path.into();
        self
    }

    /// Serves Swagger UI at `path`, like FastAPI's `docs_url`, which is `/docs` there.
    ///
    /// Its files are served under `path`, and so is the page Swagger UI's OAuth2 login returns
    /// to, at `path` followed by `/oauth2-redirect`.
    #[cfg(feature = "docs-ui")]
    #[must_use]
    pub fn swagger_ui(mut self, path: impl Into<String>) -> Self {
        self.swagger_ui = Some(path.into());
        self
    }

    /// Serves ReDoc at `path`, like FastAPI's `redoc_url`, which is `/redoc` there; its files are served under `path`.
    #[cfg(feature = "docs-ui")]
    #[must_use]
    pub fn redoc(mut self, path: impl Into<String>) -> Self {
        self.redoc = Some(path.into());
        self
    }
}
