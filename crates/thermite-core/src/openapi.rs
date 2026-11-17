mod document;
mod swagger;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderValue, Method, StatusCode};

use crate::description::ResponseDescription;
use crate::handler::{Request, Response};
use crate::route_error::SchemaProblem;
use crate::router::Router;
use crate::websocket::is_handshake;

/// Why the OpenAPI document or docs page could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OpenApiError {
    /// A docs or document path that does not start with `/`.
    #[error("the docs path `{path}` must start with `/`")]
    MissingLeadingSlash {
        /// The path as given.
        path: String,
    },
    /// The document and the docs page at the same path.
    #[error("the OpenAPI document and the docs page cannot share the path `{path}`")]
    SamePath {
        /// The path both were given.
        path: String,
    },
    /// A route at the path of the document or docs page, which would answer in its place.
    #[error("the route `{method} {path}` can never run, because the docs answer there")]
    ShadowedRoute {
        /// The route's method.
        method: Method,
        /// The route's path.
        path: String,
    },
    /// Two different models with the same name, which the document cannot tell apart.
    #[error(
        "the route `{method} {path}` uses a schema named `{name}`, but a different schema has that name"
    )]
    NameConflict {
        /// The model's name.
        name: String,
        /// The method of the route using the second model.
        method: Method,
        /// The path of the route using the second model.
        path: String,
    },
    /// Two different security schemes with the same name.
    #[error(
        "the route `{method} {path}` uses a security scheme named `{name}`, but a different scheme has that name"
    )]
    SecuritySchemeConflict {
        /// The scheme's name.
        name: String,
        /// The method of the route using the second scheme.
        method: Method,
        /// The path of the route using the second scheme.
        path: String,
    },
    /// A response given by [`OpenApi::validation_responses`] whose schema has a problem.
    #[error("the response {} that replaces the validation error {problem}", status.as_str())]
    InvalidValidationResponse {
        /// The response's status.
        status: StatusCode,
        /// What is wrong with its schema.
        problem: SchemaProblem,
    },
}

/// The settings of an app's OpenAPI document and Swagger UI docs page.
///
/// By default the document is at `/openapi.json` and the docs page at `/docs`, as in FastAPI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApi {
    title: String,
    version: String,
    openapi_path: Option<String>,
    docs_path: Option<String>,
    validation_responses: Option<Vec<ResponseDescription>>,
}

impl Default for OpenApi {
    fn default() -> Self {
        Self {
            title: "Thermite".to_owned(),
            version: "0.1.0".to_owned(),
            openapi_path: Some("/openapi.json".to_owned()),
            docs_path: Some("/docs".to_owned()),
            validation_responses: None,
        }
    }
}

impl OpenApi {
    /// The default settings, titled `Thermite`, version `0.1.0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The app's title, shown at the top of the docs.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// The app's version, shown beside its title.
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Serves the document at `path` in place of `/openapi.json`.
    #[must_use]
    pub fn openapi_path(mut self, path: impl Into<String>) -> Self {
        self.openapi_path = Some(path.into());
        self
    }

    /// Serves the docs page at `path` in place of `/docs`.
    #[must_use]
    pub fn docs_path(mut self, path: impl Into<String>) -> Self {
        self.docs_path = Some(path.into());
        self
    }

    /// Serves no document, and so no docs page either, which needs it.
    #[must_use]
    pub fn without_openapi(mut self) -> Self {
        self.openapi_path = None;
        self
    }

    /// Serves no docs page, keeping the document.
    #[must_use]
    pub fn without_docs(mut self) -> Self {
        self.docs_path = None;
        self
    }

    /// Lists these responses in place of the 422 on routes that read input, for an exception handler that replaces it.
    #[must_use]
    pub fn validation_responses(
        mut self,
        responses: impl IntoIterator<Item = ResponseDescription>,
    ) -> Self {
        self.validation_responses = Some(responses.into_iter().collect());
        self
    }
}

/// The document and docs page of one router, built once, since its routes no longer change.
#[derive(Debug, Default)]
pub struct Docs {
    pages: Vec<Page>,
}

#[derive(Debug)]
struct Page {
    path: String,
    content_type: &'static str,
    body: Bytes,
}

impl Docs {
    /// Builds the document of `router` and the docs page with the settings of `openapi`.
    ///
    /// # Errors
    ///
    /// Returns an [`OpenApiError`] when a path is invalid or taken by a route, or two models
    /// or schemes share a name.
    pub fn new(openapi: &OpenApi, router: &Router) -> Result<Self, OpenApiError> {
        let Some(openapi_path) = &openapi.openapi_path else {
            return Ok(Self::default());
        };
        let openapi_path = checked(openapi_path)?;
        let docs_path = openapi.docs_path.as_deref().map(checked).transpose()?;
        if docs_path.as_ref() == Some(&openapi_path) {
            return Err(OpenApiError::SamePath { path: openapi_path });
        }
        let mut pages = Vec::new();
        if let Some(docs_path) = docs_path {
            pages.push(Page {
                body: swagger::page(&openapi.title, &openapi_path).into(),
                path: docs_path,
                content_type: "text/html; charset=utf-8",
            });
        }
        pages.push(Page {
            body: document::build(openapi, router)?.to_string().into(),
            path: openapi_path,
            content_type: "application/json",
        });
        let docs = Self { pages };
        docs.reject_shadowed_routes(router)?;
        Ok(docs)
    }

    // a route with parameters still runs for its other paths, so only a fixed path is shadowed
    fn reject_shadowed_routes(&self, router: &Router) -> Result<(), OpenApiError> {
        let shadowed = router.operations().into_iter().find(|operation| {
            (*operation.method == Method::GET || *operation.method == Method::HEAD)
                && !operation.path.contains('{')
                && self.pages.iter().any(|page| page.path == operation.path)
        });
        match shadowed {
            Some(operation) => Err(OpenApiError::ShadowedRoute {
                method: operation.method.clone(),
                path: operation.path.to_owned(),
            }),
            None => Ok(()),
        }
    }

    /// Answers a GET or HEAD for the document or docs page, or `None` for any other request.
    #[must_use]
    pub fn respond(&self, request: &Request) -> Option<Response> {
        let page_request = request.method() == Method::GET || request.method() == Method::HEAD;
        if !page_request || is_handshake(request) {
            return None;
        }
        let page = self
            .pages
            .iter()
            .find(|page| page.path == request.uri().path())?;
        let mut response = Response::new(page.body.clone().into());
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(page.content_type));
        Some(response)
    }
}

fn checked(path: &str) -> Result<String, OpenApiError> {
    if path.starts_with('/') {
        Ok(path.to_owned())
    } else {
        Err(OpenApiError::MissingLeadingSlash {
            path: path.to_owned(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::arguments::Arguments;
    use crate::description::{Parameter, RouteDescription};
    use crate::schema::Schema;

    fn request(method: Method, path: &str) -> Request {
        http::Request::builder()
            .method(method)
            .uri(path)
            .body(Bytes::new())
            .unwrap()
    }

    fn docs(openapi: &OpenApi) -> Docs {
        Docs::new(openapi, &Router::new()).unwrap()
    }

    #[test]
    fn answers_get_and_head_on_its_paths_only() {
        let docs = docs(&OpenApi::new());

        let document = docs
            .respond(&request(Method::HEAD, "/openapi.json"))
            .unwrap();
        let page = docs.respond(&request(Method::GET, "/docs")).unwrap();

        assert_eq!(document.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(docs.respond(&request(Method::POST, "/docs")).is_none());
        assert!(docs.respond(&request(Method::GET, "/docs/")).is_none());
    }

    #[test]
    fn without_the_document_there_is_no_docs_page() {
        let docs = docs(&OpenApi::new().without_openapi());

        assert!(
            docs.respond(&request(Method::GET, "/openapi.json"))
                .is_none()
        );
        assert!(docs.respond(&request(Method::GET, "/docs")).is_none());
    }

    #[test]
    fn rejects_paths_without_a_leading_slash() {
        for openapi in [
            OpenApi::new().openapi_path("openapi.json"),
            OpenApi::new().docs_path("docs"),
        ] {
            assert!(matches!(
                Docs::new(&openapi, &Router::new()),
                Err(OpenApiError::MissingLeadingSlash { .. })
            ));
        }
    }

    fn router(descriptions: impl IntoIterator<Item = RouteDescription>) -> Router {
        let mut router = Router::new();
        for description in descriptions {
            router
                .route(description, |_: Request, _: Arguments| async {
                    Response::default()
                })
                .unwrap();
        }
        router
    }

    #[test]
    fn rejects_a_get_or_head_route_on_a_docs_path() {
        for (method, path) in [(Method::GET, "/docs"), (Method::HEAD, "/openapi.json")] {
            let outcome = Docs::new(
                &OpenApi::new(),
                &router([RouteDescription::new(method.clone(), path)]),
            );

            assert_eq!(
                outcome.err(),
                Some(OpenApiError::ShadowedRoute {
                    method,
                    path: path.to_owned()
                })
            );
        }
    }

    #[test]
    fn allows_routes_the_docs_leave_reachable() {
        let routes = router([
            RouteDescription::new(Method::POST, "/docs"),
            RouteDescription::new(Method::GET, "/{page}")
                .parameter(Parameter::path("page", Schema::string())),
            RouteDescription::new(Method::GET, "/openapi.json"),
        ]);

        assert!(Docs::new(&OpenApi::new().without_openapi(), &routes).is_ok());
        assert!(Docs::new(&OpenApi::new().openapi_path("/api.json"), &routes).is_ok());
    }

    #[test]
    fn names_the_route_whose_model_takes_a_built_in_name() {
        let routes = router([RouteDescription::new(Method::POST, "/errors")
            .body(Schema::model("ValidationError", []))]);

        assert_eq!(
            Docs::new(&OpenApi::new(), &routes).err(),
            Some(OpenApiError::NameConflict {
                name: "ValidationError".to_owned(),
                method: Method::POST,
                path: "/errors".to_owned()
            })
        );
    }

    #[test]
    fn rejects_the_document_and_the_page_on_one_path() {
        let openapi = OpenApi::new().docs_path("/openapi.json");

        assert_eq!(
            Docs::new(&openapi, &Router::new()).err(),
            Some(OpenApiError::SamePath {
                path: "/openapi.json".to_owned()
            })
        );
    }
}
