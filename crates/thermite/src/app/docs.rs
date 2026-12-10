use thermite_core::{ApiServer, Contact, DocsPaths, License, Tag};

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
    pub fn tag_metadata(mut self, tag: Tag) -> Self {
        self.openapi = self.openapi.tag_metadata(tag);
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

    /// Serves the OpenAPI document, and the docs pages with `docs-ui`, at `paths`; without it the app serves none of them.
    ///
    /// The settings above describe the API in the document, and are kept, unused, while the
    /// docs are off. The paths are checked when the app starts, which fails when one does not
    /// start with `/` or holds `?`, `#`, whitespace or a non-ASCII character, when two share a
    /// path, or when a `GET` or `HEAD` route has one of them as its fixed path; a route with a
    /// parameter still answers its other paths.
    ///
    /// ```
    /// use thermite::{App, DocsPaths};
    ///
    /// let app = App::new().title("Todos").docs(DocsPaths::new());
    /// ```
    #[must_use]
    pub fn docs(mut self, paths: DocsPaths) -> Self {
        self.docs_paths = Some(paths);
        self
    }
}
