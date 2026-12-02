use thermite_core::{ApiServer, Contact, License, Tag};

use super::App;

impl App {
    /// The app's title, shown at the top of the docs.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.openapi = self.openapi.title(title);
        self
    }

    /// A short summary of the app, shown under its title.
    #[must_use]
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.openapi = self.openapi.summary(summary);
        self
    }

    /// A description of the app, in Markdown, shown at the top of the docs.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.openapi = self.openapi.description(description);
        self
    }

    /// The app's version, shown beside its title.
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.openapi = self.openapi.version(version);
        self
    }

    /// A URL to the terms of service of the API, like FastAPI's `terms_of_service`.
    #[must_use]
    pub fn terms_of_service(mut self, url: impl Into<String>) -> Self {
        self.openapi = self.openapi.terms_of_service(url);
        self
    }

    /// Who to contact about the API, like FastAPI's `contact`.
    #[must_use]
    pub fn contact(mut self, contact: Contact) -> Self {
        self.openapi = self.openapi.contact(contact);
        self
    }

    /// The API's license, like FastAPI's `license_info`.
    #[must_use]
    pub fn license(mut self, license: License) -> Self {
        self.openapi = self.openapi.license(license);
        self
    }

    /// Describes a tag in the docs, like an entry of FastAPI's `openapi_tags`; the docs list the tags in the order added.
    ///
    /// A tag added again under the same name replaces the first, keeping its place.
    #[must_use]
    pub fn tag(mut self, tag: Tag) -> Self {
        self.openapi = self.openapi.tag(tag);
        self
    }

    /// Lists `server` in the docs after those added before it, like an entry of FastAPI's `servers`, so Swagger UI can send its requests there.
    #[must_use]
    pub fn server(mut self, server: ApiServer) -> Self {
        self.openapi = self.openapi.server(server);
        self
    }

    /// Leaves the [root path](crate::Server::with_root_path) out of the servers in the docs, like FastAPI's `root_path_in_servers=False`.
    #[must_use]
    pub fn without_root_path_in_servers(mut self) -> Self {
        self.openapi = self.openapi.without_root_path_in_servers();
        self
    }

    /// Serves the OpenAPI document at `path` in place of `/openapi.json`.
    #[must_use]
    pub fn openapi_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.openapi_path(path);
        self
    }

    /// Serves Swagger UI at `path` in place of `/docs`.
    #[must_use]
    pub fn docs_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.docs_path(path);
        self
    }

    /// Serves ReDoc at `path` in place of `/redoc`.
    #[must_use]
    pub fn redoc_path(mut self, path: impl Into<String>) -> Self {
        self.openapi = self.openapi.redoc_path(path);
        self
    }

    /// Serves no OpenAPI document, and so neither docs page, which both read it, like FastAPI's `openapi_url=None`.
    #[must_use]
    pub fn without_openapi(mut self) -> Self {
        self.openapi = self.openapi.without_openapi();
        self
    }

    /// Serves no Swagger UI, keeping the OpenAPI document and ReDoc, like FastAPI's `docs_url=None`.
    #[must_use]
    pub fn without_docs(mut self) -> Self {
        self.openapi = self.openapi.without_docs();
        self
    }

    /// Serves no ReDoc, keeping the OpenAPI document and Swagger UI, like FastAPI's `redoc_url=None`.
    #[must_use]
    pub fn without_redoc(mut self) -> Self {
        self.openapi = self.openapi.without_redoc();
        self
    }
}
