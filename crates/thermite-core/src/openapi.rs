mod document;
mod info;
mod redoc;
mod servers;
mod swagger;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderValue, Method, StatusCode};
use serde_json::Value;

use crate::connection::root_path;
use crate::description::ResponseDescription;
use crate::handler::{Request, Response};
use crate::handshake::is_handshake;
use crate::route_error::SchemaProblem;
use crate::router::Router;
pub use info::{Contact, ExternalDocs, License, Tag};
pub use servers::ApiServer;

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
    /// Two of the document, Swagger UI and ReDoc at the same path.
    #[error(
        "the OpenAPI document, Swagger UI and ReDoc need paths of their own, but two are at `{path}`"
    )]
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

/// The settings of an app's OpenAPI document and its two docs pages, Swagger UI and ReDoc.
///
/// By default the document is at `/openapi.json`, Swagger UI at `/docs` and ReDoc at `/redoc`,
/// as in FastAPI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApi {
    title: String,
    summary: Option<String>,
    description: Option<String>,
    version: String,
    terms_of_service: Option<String>,
    contact: Option<Contact>,
    license: Option<License>,
    tags: Vec<Tag>,
    servers: Vec<ApiServer>,
    root_path_in_servers: bool,
    openapi_path: Option<String>,
    docs_path: Option<String>,
    redoc_path: Option<String>,
    validation_responses: Option<Vec<ResponseDescription>>,
}

impl Default for OpenApi {
    fn default() -> Self {
        Self {
            title: "Thermite".to_owned(),
            summary: None,
            description: None,
            version: "0.1.0".to_owned(),
            terms_of_service: None,
            contact: None,
            license: None,
            tags: Vec::new(),
            servers: Vec::new(),
            root_path_in_servers: true,
            openapi_path: Some("/openapi.json".to_owned()),
            docs_path: Some("/docs".to_owned()),
            redoc_path: Some("/redoc".to_owned()),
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

    /// A short summary of the app, shown under its title.
    #[must_use]
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// A description of the app, in Markdown, shown at the top of the docs.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// A URL to the terms of service of the API.
    #[must_use]
    pub fn terms_of_service(mut self, url: impl Into<String>) -> Self {
        self.terms_of_service = Some(url.into());
        self
    }

    /// Who to contact about the API.
    #[must_use]
    pub fn contact(mut self, contact: Contact) -> Self {
        self.contact = Some(contact);
        self
    }

    /// The API's license.
    #[must_use]
    pub fn license(mut self, license: License) -> Self {
        self.license = Some(license);
        self
    }

    /// Describes a tag, listed in the docs after those added before it, like an entry of FastAPI's `openapi_tags`.
    ///
    /// A tag added again under the same name replaces the first, keeping its place.
    #[must_use]
    pub fn tag(mut self, tag: Tag) -> Self {
        match self
            .tags
            .iter_mut()
            .find(|known| known.name() == tag.name())
        {
            Some(known) => *known = tag,
            None => self.tags.push(tag),
        }
        self
    }

    /// The app's version, shown beside its title.
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Lists `server` in the docs after those added before it, like an entry of FastAPI's `servers`.
    #[must_use]
    pub fn server(mut self, server: ApiServer) -> Self {
        self.servers.push(server);
        self
    }

    /// Leaves the [root path](crate::Server::with_root_path) out of the servers the docs list, like FastAPI's `root_path_in_servers=False`.
    ///
    /// By default a request with a root path gets a document listing it first among the servers,
    /// so Swagger UI sends its requests through the proxy.
    #[must_use]
    pub fn without_root_path_in_servers(mut self) -> Self {
        self.root_path_in_servers = false;
        self
    }

    /// Serves the document at `path` in place of `/openapi.json`.
    #[must_use]
    pub fn openapi_path(mut self, path: impl Into<String>) -> Self {
        self.openapi_path = Some(path.into());
        self
    }

    /// Serves Swagger UI at `path` in place of `/docs`.
    #[must_use]
    pub fn docs_path(mut self, path: impl Into<String>) -> Self {
        self.docs_path = Some(path.into());
        self
    }

    /// Serves ReDoc at `path` in place of `/redoc`.
    #[must_use]
    pub fn redoc_path(mut self, path: impl Into<String>) -> Self {
        self.redoc_path = Some(path.into());
        self
    }

    /// Serves no document, and so neither docs page, which both read it.
    #[must_use]
    pub fn without_openapi(mut self) -> Self {
        self.openapi_path = None;
        self
    }

    /// Serves no Swagger UI, keeping the document and ReDoc, like FastAPI's `docs_url=None`.
    #[must_use]
    pub fn without_docs(mut self) -> Self {
        self.docs_path = None;
        self
    }

    /// Serves no ReDoc, keeping the document and Swagger UI, like FastAPI's `redoc_url=None`.
    #[must_use]
    pub fn without_redoc(mut self) -> Self {
        self.redoc_path = None;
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

/// The document and docs pages of one router, built once, since its routes no longer change.
///
/// A request with a [root path](crate::root_path) gets them with the prefix put in, as FastAPI
/// writes them for each request.
#[derive(Debug, Default)]
pub struct Docs {
    pages: Vec<Page>,
    title: String,
    openapi_path: String,
    root_path_in_servers: bool,
}

// a docs page made from the app's title and the path of the document it reads
type ViewerPage = fn(&str, &str) -> String;

#[derive(Debug)]
struct Page {
    path: String,
    // what a request without a root path gets
    body: Bytes,
    content: Content,
}

#[derive(Debug)]
enum Content {
    Viewer(ViewerPage),
    Document(Value),
}

impl Content {
    fn content_type(&self) -> &'static str {
        match self {
            Self::Viewer(_) => "text/html; charset=utf-8",
            Self::Document(_) => "application/json",
        }
    }
}

impl Docs {
    /// Builds the document of `router` and the docs pages with the settings of `openapi`.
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
        let viewers: [(&Option<String>, ViewerPage); 2] = [
            (&openapi.docs_path, swagger::page),
            (&openapi.redoc_path, redoc::page),
        ];
        let mut pages = Vec::new();
        for (path, page) in viewers {
            if let Some(path) = path {
                let path = checked(path)?;
                if path == openapi_path || pages.iter().any(|known: &Page| known.path == path) {
                    return Err(OpenApiError::SamePath { path });
                }
                pages.push(Page {
                    path,
                    body: page(&openapi.title, &openapi_path).into(),
                    content: Content::Viewer(page),
                });
            }
        }
        let document = document::build(openapi, router)?;
        pages.push(Page {
            body: document.to_string().into(),
            path: openapi_path.clone(),
            content: Content::Document(document),
        });
        let docs = Self {
            pages,
            title: openapi.title.clone(),
            openapi_path,
            root_path_in_servers: openapi.root_path_in_servers,
        };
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
        let mut response = Response::new(self.body(page, root_path(request)).into());
        response.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static(page.content.content_type()),
        );
        Some(response)
    }

    // FastAPI's docs routes read the root path of each request, so the links go through the proxy
    fn body(&self, page: &Page, root_path: &str) -> Bytes {
        match &page.content {
            _ if root_path.is_empty() => page.body.clone(),
            Content::Viewer(viewer) => {
                viewer(&self.title, &format!("{root_path}{}", self.openapi_path)).into()
            }
            Content::Document(document) if self.root_path_in_servers => {
                servers::with_root_path_server(document, root_path)
                    .to_string()
                    .into()
            }
            Content::Document(_) => page.body.clone(),
        }
    }
}

// for the docs pages, which put the title and the document path into HTML
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            _ => escaped.push(character),
        }
    }
    escaped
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
        let redoc = docs.respond(&request(Method::GET, "/redoc")).unwrap();

        assert_eq!(document.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(redoc.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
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
        assert!(docs.respond(&request(Method::GET, "/redoc")).is_none());
    }

    #[test]
    fn each_docs_page_can_be_moved_or_turned_off_alone() {
        let moved = docs(&OpenApi::new().redoc_path("/reference").without_docs());
        let without_redoc = docs(&OpenApi::new().without_redoc());

        assert!(moved.respond(&request(Method::GET, "/reference")).is_some());
        assert!(moved.respond(&request(Method::GET, "/redoc")).is_none());
        assert!(moved.respond(&request(Method::GET, "/docs")).is_none());
        assert!(
            without_redoc
                .respond(&request(Method::GET, "/redoc"))
                .is_none()
        );
        assert!(
            without_redoc
                .respond(&request(Method::GET, "/docs"))
                .is_some()
        );
    }

    #[test]
    fn rejects_paths_without_a_leading_slash() {
        for openapi in [
            OpenApi::new().openapi_path("openapi.json"),
            OpenApi::new().docs_path("docs"),
            OpenApi::new().redoc_path("redoc"),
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
    fn rejects_two_of_the_document_and_the_pages_on_one_path() {
        for (openapi, path) in [
            (OpenApi::new().docs_path("/openapi.json"), "/openapi.json"),
            (OpenApi::new().redoc_path("/docs"), "/docs"),
            (OpenApi::new().redoc_path("/openapi.json"), "/openapi.json"),
        ] {
            assert_eq!(
                Docs::new(&openapi, &Router::new()).err(),
                Some(OpenApiError::SamePath {
                    path: path.to_owned()
                })
            );
        }
    }

    fn body(response: &Response) -> String {
        String::from_utf8(response.body().as_bytes().unwrap().to_vec()).unwrap()
    }

    fn under_root_path(method: Method, path: &str) -> Request {
        let mut request = request(method, path);
        crate::connection::RootPath::new("/api/v1")
            .unwrap()
            .add_to(&mut request);
        request
    }

    #[test]
    fn puts_the_root_path_in_the_pages_and_first_among_the_servers() {
        let docs = docs(&OpenApi::new().server(ApiServer::new("https://stag.example.com")));

        let swagger = body(
            &docs
                .respond(&under_root_path(Method::GET, "/docs"))
                .unwrap(),
        );
        let redoc = body(
            &docs
                .respond(&under_root_path(Method::GET, "/redoc"))
                .unwrap(),
        );
        let document: Value = serde_json::from_str(&body(
            &docs
                .respond(&under_root_path(Method::GET, "/openapi.json"))
                .unwrap(),
        ))
        .unwrap();
        let plain: Value = serde_json::from_str(&body(
            &docs
                .respond(&request(Method::GET, "/openapi.json"))
                .unwrap(),
        ))
        .unwrap();

        assert!(
            swagger.contains(r#"url: "/api/v1/openapi.json","#),
            "{swagger}"
        );
        assert!(
            redoc.contains(r#"spec-url="/api/v1/openapi.json""#),
            "{redoc}"
        );
        assert_eq!(
            document["servers"],
            serde_json::json!([{ "url": "/api/v1" }, { "url": "https://stag.example.com" }])
        );
        assert_eq!(
            plain["servers"],
            serde_json::json!([{ "url": "https://stag.example.com" }])
        );
        assert!(
            body(&docs.respond(&request(Method::GET, "/docs")).unwrap())
                .contains(r#"url: "/openapi.json","#)
        );
    }

    #[test]
    fn can_leave_the_root_path_out_of_the_servers() {
        let docs = docs(&OpenApi::new().without_root_path_in_servers());

        let document: Value = serde_json::from_str(&body(
            &docs
                .respond(&under_root_path(Method::GET, "/openapi.json"))
                .unwrap(),
        ))
        .unwrap();

        assert_eq!(document.get("servers"), None);
    }

    #[test]
    fn a_tag_added_again_replaces_the_first_in_its_place() {
        let openapi = OpenApi::new()
            .tag(Tag::new("users"))
            .tag(Tag::new("items"))
            .tag(Tag::new("users").description("People"));

        assert_eq!(
            openapi.tags,
            [Tag::new("users").description("People"), Tag::new("items")]
        );
    }
}
