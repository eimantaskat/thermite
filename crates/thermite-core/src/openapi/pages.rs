use std::sync::{Arc, PoisonError, RwLock};

use bytes::Bytes;
use http::header::{CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use http::{HeaderValue, Method};
use serde_json::Value;

#[cfg(feature = "docs-ui")]
use super::assets::{self, Asset};
use super::{DocsPaths, OpenApi, OpenApiError, checked, document, servers};
#[cfg(feature = "docs-ui")]
use super::{csp, redoc, swagger, under};
use crate::connection::root_path;
use crate::handler::{Request, Response};
use crate::handshake::is_handshake;
use crate::router::Router;

/// The document and docs pages of one router, built once, since its routes no longer change.
///
/// A request with a [root path](crate::root_path) gets them with the prefix put in, as FastAPI
/// writes them for each request; the last root path's are kept, so a server with one builds
/// them once. The default serves nothing, for an app whose docs are off.
#[derive(Debug, Default)]
pub struct DocsPages {
    built: Option<Built>,
}

#[derive(Debug)]
struct Built {
    entries: Vec<Entry>,
    #[cfg(feature = "docs-ui")]
    title: String,
    #[cfg(feature = "docs-ui")]
    openapi_path: String,
    root_path_in_servers: bool,
    document: Value,
    // what a request without a root path gets
    plain: Arc<Rendered>,
    last_root_path: RwLock<Option<Arc<Rendered>>>,
    #[cfg(feature = "docs-ui")]
    swagger_ui_policy: HeaderValue,
}

#[derive(Debug)]
struct Entry {
    path: String,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Document,
    #[cfg(feature = "docs-ui")]
    SwaggerUi,
    #[cfg(feature = "docs-ui")]
    OAuth2Redirect {
        swagger_ui: String,
    },
    #[cfg(feature = "docs-ui")]
    Redoc,
    #[cfg(feature = "docs-ui")]
    Asset(&'static Asset),
}

// the bodies of the entries for one root path, in the order of the entries; a file's is empty
#[derive(Debug)]
struct Rendered {
    root_path: String,
    bodies: Vec<Bytes>,
}

impl DocsPages {
    /// Builds the document of `router` with the settings of `openapi`, served at `paths` with the docs pages named there.
    ///
    /// # Errors
    ///
    /// Returns an [`OpenApiError`] when a path is invalid, two things share one, or a route
    /// would be hidden by one, when two models or schemes share a name, or, with Swagger UI,
    /// when an absolute URL it may reach has no plain `http` or `https` origin.
    pub fn new(
        openapi: &OpenApi,
        paths: &DocsPaths,
        router: &Router,
    ) -> Result<Self, OpenApiError> {
        let openapi_path = checked(&paths.openapi)?;
        let entries = vec![Entry {
            path: openapi_path.clone(),
            kind: Kind::Document,
        }];
        #[cfg(feature = "docs-ui")]
        let entries = with_pages(entries, paths)?;
        reject_shared_paths(&entries)?;
        reject_shadowed_routes(&entries, router)?;
        let document = document::build(openapi, router)?;
        #[cfg(feature = "docs-ui")]
        let swagger_ui_policy = policy(&csp::swagger_ui(&csp::declared_origins(&document)?));
        let mut built = Built {
            entries,
            #[cfg(feature = "docs-ui")]
            title: openapi.title.clone(),
            #[cfg(feature = "docs-ui")]
            openapi_path,
            root_path_in_servers: openapi.root_path_in_servers,
            document,
            plain: Arc::new(Rendered {
                root_path: String::new(),
                bodies: Vec::new(),
            }),
            last_root_path: RwLock::new(None),
            #[cfg(feature = "docs-ui")]
            swagger_ui_policy,
        };
        built.plain = Arc::new(built.render(""));
        Ok(Self { built: Some(built) })
    }

    /// Answers a GET or HEAD for the document, a docs page or one of its files, or `None` for any other request.
    #[must_use]
    pub fn respond(&self, request: &Request) -> Option<Response> {
        let built = self.built.as_ref()?;
        let page_request = request.method() == Method::GET || request.method() == Method::HEAD;
        if !page_request || is_handshake(request) {
            return None;
        }
        let path = request.uri().path();
        let index = built.entries.iter().position(|entry| entry.path == path)?;
        Some(built.respond(index, request))
    }
}

impl Built {
    fn respond(&self, index: usize, request: &Request) -> Response {
        let kind = &self.entries[index].kind;
        let (content_type, policy) = match kind {
            Kind::Document => ("application/json", None),
            #[cfg(feature = "docs-ui")]
            Kind::SwaggerUi => (HTML, Some(self.swagger_ui_policy.clone())),
            #[cfg(feature = "docs-ui")]
            Kind::OAuth2Redirect { .. } => (HTML, Some(policy(csp::OAUTH2_REDIRECT))),
            #[cfg(feature = "docs-ui")]
            Kind::Redoc => (HTML, Some(policy(csp::REDOC))),
            #[cfg(feature = "docs-ui")]
            Kind::Asset(asset) => return asset.respond(request.headers()),
        };
        let rendered = self.rendered(root_path(request));
        let body = rendered.bodies.get(index).cloned().unwrap_or_default();
        let mut response = Response::new(body.into());
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        if let Some(policy) = policy {
            headers.insert(CONTENT_SECURITY_POLICY, policy);
        }
        response
    }

    // FastAPI's docs routes read the root path of each request, so the links go through the proxy
    fn rendered(&self, root_path: &str) -> Arc<Rendered> {
        if root_path.is_empty() {
            return Arc::clone(&self.plain);
        }
        let cached = self
            .last_root_path
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(rendered) = cached.filter(|rendered| rendered.root_path == root_path) {
            return rendered;
        }
        let rendered = Arc::new(self.render(root_path));
        *self
            .last_root_path
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&rendered));
        rendered
    }

    fn render(&self, root_path: &str) -> Rendered {
        #[cfg(feature = "docs-ui")]
        let openapi_url = format!("{root_path}{}", self.openapi_path);
        let bodies = self
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                Kind::Document if self.root_path_in_servers && !root_path.is_empty() => {
                    servers::with_root_path_server(&self.document, root_path)
                        .to_string()
                        .into()
                }
                Kind::Document => self.document.to_string().into(),
                #[cfg(feature = "docs-ui")]
                Kind::SwaggerUi => swagger::page(
                    &self.title,
                    &openapi_url,
                    &format!("{root_path}{}", entry.path),
                )
                .into(),
                #[cfg(feature = "docs-ui")]
                Kind::OAuth2Redirect { swagger_ui } => {
                    swagger::oauth2_redirect_page(&format!("{root_path}{swagger_ui}")).into()
                }
                #[cfg(feature = "docs-ui")]
                Kind::Redoc => redoc::page(
                    &self.title,
                    &openapi_url,
                    &format!("{root_path}{}", entry.path),
                )
                .into(),
                #[cfg(feature = "docs-ui")]
                Kind::Asset(_) => Bytes::new(),
            })
            .collect();
        Rendered {
            root_path: root_path.to_owned(),
            bodies,
        }
    }
}

#[cfg(feature = "docs-ui")]
const HTML: &str = "text/html; charset=utf-8";

// a policy is built from fixed text and plain origins, so the fallback is never sent
#[cfg(feature = "docs-ui")]
fn policy(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or_else(|_| HeaderValue::from_static(csp::OAUTH2_REDIRECT))
}

// the pages before their files, so two pages on one path are named by it
#[cfg(feature = "docs-ui")]
fn with_pages(mut entries: Vec<Entry>, paths: &DocsPaths) -> Result<Vec<Entry>, OpenApiError> {
    let swagger_ui = paths.swagger_ui.as_deref().map(checked).transpose()?;
    let redoc = paths.redoc.as_deref().map(checked).transpose()?;
    if let Some(swagger_ui) = &swagger_ui {
        entries.push(Entry {
            path: swagger_ui.clone(),
            kind: Kind::SwaggerUi,
        });
        entries.push(Entry {
            path: under(swagger_ui, swagger::OAUTH2_REDIRECT_PAGE),
            kind: Kind::OAuth2Redirect {
                swagger_ui: swagger_ui.clone(),
            },
        });
    }
    if let Some(redoc) = &redoc {
        entries.push(Entry {
            path: redoc.clone(),
            kind: Kind::Redoc,
        });
    }
    if let Some(swagger_ui) = &swagger_ui {
        add_files(&mut entries, swagger_ui, &assets::SWAGGER_UI);
    }
    if let Some(redoc) = &redoc {
        add_files(&mut entries, redoc, &assets::REDOC);
    }
    Ok(entries)
}

#[cfg(feature = "docs-ui")]
fn add_files(entries: &mut Vec<Entry>, page_path: &str, files: &[&'static Asset]) {
    entries.extend(files.iter().map(|&asset| Entry {
        path: under(page_path, &asset.file_name()),
        kind: Kind::Asset(asset),
    }));
}

fn reject_shared_paths(entries: &[Entry]) -> Result<(), OpenApiError> {
    for (index, entry) in entries.iter().enumerate() {
        if entries[..index]
            .iter()
            .any(|known| known.path == entry.path)
        {
            return Err(OpenApiError::SamePath {
                path: entry.path.clone(),
            });
        }
    }
    Ok(())
}

// a route with parameters still runs for its other paths, so only a fixed path is shadowed
fn reject_shadowed_routes(entries: &[Entry], router: &Router) -> Result<(), OpenApiError> {
    let shadowed = router.operations().into_iter().find(|operation| {
        (*operation.method == Method::GET || *operation.method == Method::HEAD)
            && !operation.path.contains('{')
            && entries.iter().any(|entry| entry.path == operation.path)
    });
    match shadowed {
        Some(operation) => Err(OpenApiError::ShadowedRoute {
            method: operation.method.clone(),
            path: operation.path.to_owned(),
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::arguments::Arguments;
    use crate::connection::RootPath;
    use crate::description::{Parameter, RouteDescription};
    use crate::openapi::ApiServer;
    use crate::schema::Schema;

    fn request(method: Method, path: &str) -> Request {
        http::Request::builder()
            .method(method)
            .uri(path)
            .body(Bytes::new())
            .unwrap()
    }

    fn under_root_path(method: Method, path: &str) -> Request {
        let mut request = request(method, path);
        RootPath::new("/api/v1").unwrap().add_to(&mut request);
        request
    }

    fn pages(openapi: &OpenApi, paths: &DocsPaths) -> DocsPages {
        DocsPages::new(openapi, paths, &Router::new()).unwrap()
    }

    fn body(response: &Response) -> String {
        String::from_utf8(response.body().as_bytes().unwrap().to_vec()).unwrap()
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
    fn the_default_serves_nothing() {
        let pages = DocsPages::default();

        for path in ["/openapi.json", "/docs", "/redoc"] {
            assert!(pages.respond(&request(Method::GET, path)).is_none());
        }
    }

    #[test]
    fn answers_get_and_head_for_the_document_only_at_its_path() {
        let pages = pages(&OpenApi::new(), &DocsPaths::new());

        let document = pages
            .respond(&request(Method::HEAD, "/openapi.json"))
            .unwrap();

        assert_eq!(document.headers()[CONTENT_TYPE], "application/json");
        assert!(document.headers().get(CONTENT_SECURITY_POLICY).is_none());
        assert!(
            pages
                .respond(&request(Method::GET, "/openapi.json"))
                .is_some()
        );
        assert!(
            pages
                .respond(&request(Method::POST, "/openapi.json"))
                .is_none()
        );
        assert!(
            pages
                .respond(&request(Method::GET, "/openapi.json/"))
                .is_none()
        );
        assert!(pages.respond(&request(Method::GET, "/docs")).is_none());
        assert!(pages.respond(&request(Method::GET, "/redoc")).is_none());
    }

    #[test]
    fn moves_the_document() {
        let pages = pages(&OpenApi::new(), &DocsPaths::new().openapi("/api.json"));

        assert!(pages.respond(&request(Method::GET, "/api.json")).is_some());
        assert!(
            pages
                .respond(&request(Method::GET, "/openapi.json"))
                .is_none()
        );
    }

    #[test]
    fn rejects_a_document_path_without_a_leading_slash() {
        assert_eq!(
            DocsPages::new(
                &OpenApi::new(),
                &DocsPaths::new().openapi("openapi.json"),
                &Router::new()
            )
            .err(),
            Some(OpenApiError::MissingLeadingSlash {
                path: "openapi.json".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_document_path_no_request_can_have() {
        for path in [
            "/openapi.json?",
            "/openapi.json#top",
            "/open api.json",
            "/openapi.json\t",
            "/openapi.json\u{7f}",
            "/öpenapi.json",
        ] {
            assert_eq!(
                DocsPages::new(
                    &OpenApi::new(),
                    &DocsPaths::new().openapi(path),
                    &Router::new()
                )
                .err(),
                Some(OpenApiError::UnmatchablePath {
                    path: path.to_owned()
                }),
                "{path:?}"
            );
        }
        let path = "/~!$&'()*+,;=:@-._%20";
        assert!(
            pages(&OpenApi::new(), &DocsPaths::new().openapi(path))
                .respond(&request(Method::GET, path))
                .is_some()
        );
    }

    #[test]
    fn rejects_a_get_or_head_route_on_the_document_path() {
        for (method, path) in [
            (Method::GET, "/openapi.json"),
            (Method::HEAD, "/openapi.json"),
        ] {
            let outcome = DocsPages::new(
                &OpenApi::new(),
                &DocsPaths::new(),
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
    fn allows_routes_the_document_leaves_reachable() {
        let routes = router([
            RouteDescription::new(Method::POST, "/openapi.json"),
            RouteDescription::new(Method::GET, "/{page}")
                .parameter(Parameter::path("page", Schema::string())),
            RouteDescription::new(Method::GET, "/docs"),
        ]);

        assert!(DocsPages::new(&OpenApi::new(), &DocsPaths::new(), &routes).is_ok());
    }

    #[test]
    fn names_the_route_whose_model_takes_a_built_in_name() {
        let routes = router([RouteDescription::new(Method::POST, "/errors")
            .body(Schema::model("ValidationError", []))]);

        assert_eq!(
            DocsPages::new(&OpenApi::new(), &DocsPaths::new(), &routes).err(),
            Some(OpenApiError::NameConflict {
                name: "ValidationError".to_owned(),
                method: Method::POST,
                path: "/errors".to_owned()
            })
        );
    }

    fn document(pages: &DocsPages, request: &Request) -> Value {
        serde_json::from_str(&body(&pages.respond(request).unwrap())).unwrap()
    }

    #[test]
    fn puts_the_root_path_first_among_the_servers() {
        let pages = pages(
            &OpenApi::new().server(ApiServer::new("https://stag.example.com")),
            &DocsPaths::new(),
        );

        assert_eq!(
            document(&pages, &under_root_path(Method::GET, "/openapi.json"))["servers"],
            serde_json::json!([{ "url": "/api/v1" }, { "url": "https://stag.example.com" }])
        );
        assert_eq!(
            document(&pages, &request(Method::GET, "/openapi.json"))["servers"],
            serde_json::json!([{ "url": "https://stag.example.com" }])
        );
    }

    #[test]
    fn can_leave_the_root_path_out_of_the_servers() {
        let pages = pages(
            &OpenApi::new().without_root_path_in_servers(),
            &DocsPaths::new(),
        );

        let document = document(&pages, &under_root_path(Method::GET, "/openapi.json"));

        assert_eq!(document.get("servers"), None);
    }

    #[test]
    fn keeps_what_it_built_for_the_last_root_path() {
        let pages = pages(&OpenApi::new(), &DocsPaths::new());
        let built = pages.built.as_ref().unwrap();

        let first = built.rendered("/api/v1");
        let again = built.rendered("/api/v1");
        let other = built.rendered("/api/v2");

        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(other.root_path, "/api/v2");
        assert!(Arc::ptr_eq(&built.rendered("/api/v2"), &other));
        assert!(!Arc::ptr_eq(&built.rendered("/api/v1"), &first));
        assert!(Arc::ptr_eq(&built.rendered(""), &built.plain));
    }

    #[cfg(feature = "docs-ui")]
    mod docs_ui {
        use http::StatusCode;
        use http::header::{CACHE_CONTROL, ETAG, IF_NONE_MATCH};

        use super::*;

        fn all_pages(openapi: &OpenApi) -> DocsPages {
            pages(
                openapi,
                &DocsPaths::new().swagger_ui("/docs").redoc("/redoc"),
            )
        }

        fn policy(response: &Response) -> &str {
            response.headers()[CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
        }

        #[test]
        fn serves_each_page_with_its_policy() {
            let pages = all_pages(&OpenApi::new());

            let swagger_ui = pages.respond(&request(Method::GET, "/docs")).unwrap();
            let redirect = pages
                .respond(&request(Method::GET, "/docs/oauth2-redirect"))
                .unwrap();
            let redoc = pages.respond(&request(Method::HEAD, "/redoc")).unwrap();

            for page in [&swagger_ui, &redirect, &redoc] {
                assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
            }
            assert_eq!(policy(&swagger_ui), csp::swagger_ui(&[]));
            assert_eq!(policy(&redirect), csp::OAUTH2_REDIRECT);
            assert_eq!(policy(&redoc), csp::REDOC);
            assert!(body(&swagger_ui).contains(r#"data-openapi-url="/openapi.json""#));
            assert!(body(&redoc).contains(r#"spec-url="/openapi.json""#));
            assert!(pages.respond(&request(Method::GET, "/docs/")).is_none());
        }

        #[test]
        fn swagger_ui_may_reach_the_origins_the_document_names() {
            let pages =
                all_pages(&OpenApi::new().server(ApiServer::new("https://api.example.com/v1")));

            let swagger_ui = pages.respond(&request(Method::GET, "/docs")).unwrap();

            assert!(policy(&swagger_ui).ends_with("connect-src 'self' https://api.example.com"));
        }

        #[test]
        fn serves_only_the_pages_named() {
            let swagger_ui = pages(&OpenApi::new(), &DocsPaths::new().swagger_ui("/docs"));
            let redoc = pages(&OpenApi::new(), &DocsPaths::new().redoc("/reference"));

            assert!(swagger_ui.respond(&request(Method::GET, "/docs")).is_some());
            assert!(
                swagger_ui
                    .respond(&request(Method::GET, "/redoc"))
                    .is_none()
            );
            assert!(redoc.respond(&request(Method::GET, "/reference")).is_some());
            assert!(redoc.respond(&request(Method::GET, "/docs")).is_none());
            assert!(
                redoc
                    .respond(&request(Method::GET, "/docs/oauth2-redirect"))
                    .is_none()
            );
        }

        #[test]
        fn serves_a_file_with_a_hashed_name_for_a_year() {
            let pages = all_pages(&OpenApi::new());
            let path = format!("/docs/{}", assets::SWAGGER_UI_BUNDLE.file_name());

            let file = pages.respond(&request(Method::GET, &path)).unwrap();
            let head = pages.respond(&request(Method::HEAD, &path)).unwrap();

            assert_eq!(file.status(), StatusCode::OK);
            assert_eq!(
                file.headers()[CONTENT_TYPE],
                "text/javascript; charset=utf-8"
            );
            assert_eq!(
                file.headers()[CACHE_CONTROL],
                "public, max-age=31536000, immutable"
            );
            assert_eq!(file.headers()["x-content-type-options"], "nosniff");
            assert_eq!(head.headers()[ETAG], file.headers()[ETAG]);
            assert!(file.headers().get(CONTENT_SECURITY_POLICY).is_none());
            assert!(
                pages
                    .respond(&request(Method::GET, "/docs/swagger-ui-bundle.js"))
                    .is_none()
            );
        }

        #[test]
        fn answers_304_for_a_file_the_client_holds() {
            let pages = all_pages(&OpenApi::new());
            let path = format!("/redoc/{}", assets::REDOC_BUNDLE.file_name());
            let etag = pages
                .respond(&request(Method::GET, &path))
                .unwrap()
                .headers()[ETAG]
                .clone();
            let conditional = |tags: &str| {
                let mut request = request(Method::GET, &path);
                request
                    .headers_mut()
                    .insert(IF_NONE_MATCH, HeaderValue::from_str(tags).unwrap());
                pages.respond(&request).unwrap()
            };

            let held = conditional(&format!("\"other\", W/{}", etag.to_str().unwrap()));
            let changed = conditional("\"other\"");

            assert_eq!(held.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(held.headers()[ETAG], etag);
            assert!(held.headers().get(CONTENT_TYPE).is_none());
            assert!(held.body().as_bytes().unwrap().is_empty());
            assert_eq!(changed.status(), StatusCode::OK);
        }

        #[test]
        fn serves_the_licenses_under_their_own_names() {
            let pages = all_pages(&OpenApi::new());

            for path in [
                "/docs/LICENSE",
                "/docs/NOTICE",
                "/docs/swagger-ui-bundle.js.LICENSE.txt",
                "/redoc/LICENSE",
                "/redoc/redoc.standalone.js.LICENSE.txt",
            ] {
                let file = pages.respond(&request(Method::GET, path)).unwrap();

                assert_eq!(
                    file.headers()[CONTENT_TYPE],
                    "text/plain; charset=utf-8",
                    "{path}"
                );
                assert_eq!(file.headers()[CACHE_CONTROL], "no-cache", "{path}");
            }
            assert!(
                body(
                    &pages
                        .respond(&request(Method::GET, "/docs/NOTICE"))
                        .unwrap()
                )
                .contains("SmartBear Software")
            );
        }

        #[test]
        fn puts_the_root_path_in_the_pages() {
            let pages = all_pages(&OpenApi::new());

            let swagger_ui = body(
                &pages
                    .respond(&under_root_path(Method::GET, "/docs"))
                    .unwrap(),
            );
            let redirect = body(
                &pages
                    .respond(&under_root_path(Method::GET, "/docs/oauth2-redirect"))
                    .unwrap(),
            );
            let redoc = body(
                &pages
                    .respond(&under_root_path(Method::GET, "/redoc"))
                    .unwrap(),
            );

            assert!(swagger_ui.contains(r#"data-openapi-url="/api/v1/openapi.json""#));
            assert!(
                swagger_ui.contains(r#"data-oauth2-redirect-url="/api/v1/docs/oauth2-redirect""#)
            );
            assert!(swagger_ui.contains(&format!(
                r#"src="/api/v1/docs/{}""#,
                assets::SWAGGER_UI_BUNDLE.file_name()
            )));
            assert!(redirect.contains(&format!(
                r#"src="/api/v1/docs/{}""#,
                assets::OAUTH2_REDIRECT.file_name()
            )));
            assert!(redoc.contains(r#"spec-url="/api/v1/openapi.json""#));
            assert!(
                body(&pages.respond(&request(Method::GET, "/docs")).unwrap())
                    .contains(r#"data-openapi-url="/openapi.json""#)
            );
        }

        #[test]
        fn serves_the_files_of_a_page_at_the_root_without_a_double_slash() {
            let pages = pages(&OpenApi::new(), &DocsPaths::new().swagger_ui("/"));

            assert!(pages.respond(&request(Method::GET, "/")).is_some());
            assert!(
                pages
                    .respond(&request(Method::GET, "/oauth2-redirect"))
                    .is_some()
            );
            assert!(pages.respond(&request(Method::GET, "/NOTICE")).is_some());
        }

        #[test]
        fn rejects_page_paths_without_a_leading_slash() {
            for paths in [
                DocsPaths::new().swagger_ui("docs"),
                DocsPaths::new().redoc("redoc"),
            ] {
                assert!(matches!(
                    DocsPages::new(&OpenApi::new(), &paths, &Router::new()),
                    Err(OpenApiError::MissingLeadingSlash { .. })
                ));
            }
        }

        #[test]
        fn rejects_page_paths_no_request_can_have() {
            for paths in [
                DocsPaths::new().swagger_ui("/docs?"),
                DocsPaths::new().redoc("/re doc"),
                DocsPaths::new().redoc("/redoc#"),
            ] {
                assert!(matches!(
                    DocsPages::new(&OpenApi::new(), &paths, &Router::new()),
                    Err(OpenApiError::UnmatchablePath { .. })
                ));
            }
        }

        #[test]
        fn refuses_a_server_swagger_ui_cannot_be_allowed_to_reach() {
            let outcome = DocsPages::new(
                &OpenApi::new().server(ApiServer::new("https://ex%61mple.com")),
                &DocsPaths::new().swagger_ui("/docs"),
                &Router::new(),
            );

            assert_eq!(
                outcome.err(),
                Some(OpenApiError::UnreachableUrl {
                    url: "https://ex%61mple.com".to_owned(),
                    problem: crate::openapi::UrlProblem::PercentEncoded
                })
            );
        }

        #[test]
        fn leaves_a_templated_server_out_of_the_policy() {
            let pages =
                all_pages(&OpenApi::new().server(ApiServer::new("https://{tenant}.example.com")));

            let swagger_ui = pages.respond(&request(Method::GET, "/docs")).unwrap();

            assert_eq!(policy(&swagger_ui), csp::swagger_ui(&[]));
        }

        #[test]
        fn rejects_two_things_on_one_path() {
            for (paths, path) in [
                (
                    DocsPaths::new().swagger_ui("/openapi.json"),
                    "/openapi.json",
                ),
                (DocsPaths::new().swagger_ui("/docs").redoc("/docs"), "/docs"),
                (
                    DocsPaths::new()
                        .swagger_ui("/docs")
                        .redoc("/docs/oauth2-redirect"),
                    "/docs/oauth2-redirect",
                ),
                (
                    DocsPaths::new()
                        .openapi("/docs/LICENSE")
                        .swagger_ui("/docs"),
                    "/docs/LICENSE",
                ),
                (
                    DocsPaths::new().swagger_ui("/docs").redoc("/docs/"),
                    "/docs/LICENSE",
                ),
            ] {
                assert_eq!(
                    DocsPages::new(&OpenApi::new(), &paths, &Router::new()).err(),
                    Some(OpenApiError::SamePath {
                        path: path.to_owned()
                    })
                );
            }
        }

        #[test]
        fn rejects_a_route_on_a_page_or_one_of_its_files() {
            let file = format!("/docs/{}", assets::SWAGGER_UI_CSS.file_name());
            for path in [
                "/docs",
                "/docs/oauth2-redirect",
                "/docs/NOTICE",
                &file,
                "/redoc",
            ] {
                let outcome = DocsPages::new(
                    &OpenApi::new(),
                    &DocsPaths::new().swagger_ui("/docs").redoc("/redoc"),
                    &router([RouteDescription::new(Method::GET, path)]),
                );

                assert_eq!(
                    outcome.err(),
                    Some(OpenApiError::ShadowedRoute {
                        method: Method::GET,
                        path: path.to_owned()
                    })
                );
            }
        }
    }
}
