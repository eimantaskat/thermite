#[cfg(feature = "docs-ui")]
mod assets;
#[cfg(feature = "docs-ui")]
mod csp;
mod document;
mod info;
mod pages;
mod paths;
#[cfg(feature = "docs-ui")]
mod redoc;
mod servers;
#[cfg(feature = "docs-ui")]
mod swagger;
mod url_problem;

use http::{Method, StatusCode};

use crate::description::ResponseDescription;
use crate::route_error::SchemaProblem;
pub use info::{Contact, ExternalDocs, License, Tag};
pub use pages::DocsPages;
pub use paths::DocsPaths;
pub use servers::ApiServer;
pub use url_problem::UrlProblem;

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
    /// A docs or document path no request can have: one holding `?`, `#`, whitespace, a control
    /// character or a non-ASCII character, which a request's path carries percent-encoded.
    #[error(
        "the docs path `{path}` can never match a request; write it without `?`, `#`, whitespace or non-ASCII characters"
    )]
    UnmatchablePath {
        /// The path as given.
        path: String,
    },
    /// An absolute URL the document names for Swagger UI to reach, a server or a security
    /// scheme's token, refresh or OpenID Connect URL, which the page's policy cannot allow as given.
    #[error(
        "the document names the URL `{url}`, which Swagger UI cannot be allowed to reach: {problem}"
    )]
    UnreachableUrl {
        /// The URL as given.
        url: String,
        /// What is wrong with it.
        problem: UrlProblem,
    },
    /// Two of the document, the docs pages and their files at the same path.
    #[error(
        "the OpenAPI document, the docs pages and their files need paths of their own, but two are at `{path}`"
    )]
    SamePath {
        /// The path both were given.
        path: String,
    },
    /// A `GET` or `HEAD` route whose fixed path is that of the document, a docs page or one of its files, which answer in its place.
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
    /// Two routes with the same operation id, given with
    /// [`RouteDescription::with_operation_id`](crate::RouteDescription::with_operation_id) or
    /// made from their names, paths and methods, which a client generated from the document
    /// cannot tell apart.
    #[error(
        "the routes `{other_method} {other_path}` and `{method} {path}` both have the operation id `{operation_id}`; give one of them another operation id"
    )]
    DuplicateOperationId {
        /// The id both routes have.
        operation_id: String,
        /// The method of the second route.
        method: Method,
        /// The path of the second route.
        path: String,
        /// The method of the first route.
        other_method: Method,
        /// The path of the first route.
        other_path: String,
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

/// The settings of an app's OpenAPI document: its title and the rest of what it says about the API.
///
/// Where the document and the docs pages are served is set apart, by [`DocsPaths`].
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
    pub fn tag_metadata(mut self, tag: Tag) -> Self {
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

// for the docs pages, which put the title and the document path into HTML
#[cfg(feature = "docs-ui")]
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

// a file or page served under a page's path
#[cfg(feature = "docs-ui")]
fn under(path: &str, name: &str) -> String {
    format!("{}/{name}", path.trim_end_matches('/'))
}

fn checked(path: &str) -> Result<String, OpenApiError> {
    let path = path.to_owned();
    if !path.starts_with('/') {
        Err(OpenApiError::MissingLeadingSlash { path })
    } else if path.contains(['?', '#']) || !path.bytes().all(|byte| byte.is_ascii_graphic()) {
        Err(OpenApiError::UnmatchablePath { path })
    } else {
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_added_again_replaces_the_first_in_its_place() {
        let openapi = OpenApi::new()
            .tag_metadata(Tag::new("users"))
            .tag_metadata(Tag::new("items"))
            .tag_metadata(Tag::new("users").description("People"));

        assert_eq!(
            openapi.tags,
            [Tag::new("users").description("People"), Tag::new("items")]
        );
    }
}
