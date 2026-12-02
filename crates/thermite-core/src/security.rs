mod credentials;
mod oauth2_flow;

use http::header::InvalidHeaderValue;
use http::header::WWW_AUTHENTICATE;
use http::{HeaderName, HeaderValue, StatusCode};
#[cfg(feature = "openapi")]
use serde_json::Value;

use crate::description::ResponseDescription;
use crate::http_error::HttpError;
#[cfg(feature = "openapi")]
use crate::schema::{JsonSchema, entries};

pub use credentials::{
    HttpAuthorizationCredentials, HttpBasicCredentials, InvalidCredentials, read_api_key,
    read_authorization, read_basic_credentials, read_bearer_credentials, read_bearer_token,
};
pub use oauth2_flow::OAuth2Flow;

/// Where an API key is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApiKeyLocation {
    /// A query parameter.
    Query,
    /// A header.
    Header,
    /// A cookie.
    Cookie,
}

#[cfg(feature = "openapi")]
impl ApiKeyLocation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }
}

/// A security scheme as the docs show it, such as an OAuth2 password flow or an API key header.
///
/// Its name defaults to the kind of scheme, as in FastAPI, such as `HTTPBearer`. A route
/// lists its [scopes](crate::RouteDescription::with_scopes) beside each OAuth2 and OpenID Connect
/// scheme it requires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecuritySchemeDescription {
    scheme_name: String,
    description: Option<String>,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    ApiKey(ApiKey),
    HttpBasic { realm: Realm },
    HttpBearer { bearer_format: Option<String> },
    OAuth2(OAuth2Flow),
    OpenIdConnect { url: String },
}

// only the 401 names it, so two schemes the docs show alike are one scheme whatever their realms, as in FastAPI
#[derive(Debug, Clone, Default)]
struct Realm(Option<String>);

impl PartialEq for Realm {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Realm {}

impl Realm {
    // `Basic realm="..."`, the realm a quoted string as RFC 9110 writes one
    fn challenge(&self) -> Result<HeaderValue, InvalidHeaderValue> {
        let Some(realm) = &self.0 else {
            return Ok(HeaderValue::from_static("Basic"));
        };
        let quoted = realm.replace('\\', "\\\\").replace('"', "\\\"");
        HeaderValue::try_from(format!("Basic realm=\"{quoted}\""))
    }
}

#[derive(Debug, Clone)]
struct ApiKey {
    location: ApiKeyLocation,
    // as written, for the docs
    name: String,
    // parsed once for comparisons; None for other locations and for invalid names
    header_name: Option<HeaderName>,
}

impl ApiKey {
    // a parsed header name is lowercase, so two keys from one header in different cases are one
    fn declared_name(&self) -> &str {
        self.header_name
            .as_ref()
            .map_or(&self.name, HeaderName::as_str)
    }
}

impl PartialEq for ApiKey {
    fn eq(&self, other: &Self) -> bool {
        self.location == other.location && self.declared_name() == other.declared_name()
    }
}

impl Eq for ApiKey {}

impl SecuritySchemeDescription {
    fn new(scheme_name: &str, kind: Kind) -> Self {
        Self {
            scheme_name: scheme_name.to_owned(),
            description: None,
            kind,
        }
    }

    /// An API key read from `location` under `name`, like FastAPI's `APIKeyQuery`, `APIKeyHeader` and `APIKeyCookie`.
    #[must_use]
    pub fn api_key(location: ApiKeyLocation, name: impl Into<String>) -> Self {
        let scheme_name = match location {
            ApiKeyLocation::Query => "APIKeyQuery",
            ApiKeyLocation::Header => "APIKeyHeader",
            ApiKeyLocation::Cookie => "APIKeyCookie",
        };
        let name = name.into();
        let header_name = match location {
            ApiKeyLocation::Header => HeaderName::from_bytes(name.as_bytes()).ok(),
            ApiKeyLocation::Query | ApiKeyLocation::Cookie => None,
        };
        let key = ApiKey {
            location,
            name,
            header_name,
        };
        Self::new(scheme_name, Kind::ApiKey(key))
    }

    /// HTTP basic authentication, like FastAPI's `HTTPBasic`.
    #[must_use]
    pub fn http_basic() -> Self {
        Self::new("HTTPBasic", Kind::HttpBasic { realm: Realm(None) })
    }

    /// HTTP basic authentication in `realm`, like FastAPI's `HTTPBasic(realm=...)`, which its 401 names as `Basic realm="..."`.
    ///
    /// A `"` or `\` in the realm is escaped, which FastAPI leaves as it is. The docs don't
    /// show the realm, so the scheme is the same as any other basic scheme of its name. A realm
    /// that can't go in a header, such as one with a line break, makes adding a route requiring the scheme fail with
    /// [`RouteError::InvalidRealm`](crate::RouteError::InvalidRealm).
    #[must_use]
    pub fn http_basic_with_realm(realm: impl Into<String>) -> Self {
        let realm = Realm(Some(realm.into()));
        Self::new("HTTPBasic", Kind::HttpBasic { realm })
    }

    /// A bearer token in the `Authorization` header, like FastAPI's `HTTPBearer`.
    #[must_use]
    pub fn http_bearer() -> Self {
        Self::new(
            "HTTPBearer",
            Kind::HttpBearer {
                bearer_format: None,
            },
        )
    }

    /// A bearer token the docs say is in `bearer_format`, such as `JWT`, like FastAPI's `HTTPBearer(bearerFormat=...)`.
    #[must_use]
    pub fn http_bearer_with_format(bearer_format: impl Into<String>) -> Self {
        let bearer_format = Some(bearer_format.into());
        Self::new("HTTPBearer", Kind::HttpBearer { bearer_format })
    }

    /// OAuth2's password flow, like FastAPI's `OAuth2PasswordBearer`: a bearer token got from `token_url`.
    ///
    /// The docs' Authorize button logs in by posting a form to `token_url`. It is
    /// [`oauth2`](Self::oauth2) with [`OAuth2Flow::password`], which also takes a refresh URL
    /// and scopes.
    #[must_use]
    pub fn oauth2_password(token_url: impl Into<String>) -> Self {
        Self::oauth2(OAuth2Flow::password(token_url))
    }

    /// A bearer token got through `flow`, named after it: `OAuth2PasswordBearer` or `OAuth2AuthorizationCodeBearer`, as in FastAPI.
    #[must_use]
    pub fn oauth2(flow: OAuth2Flow) -> Self {
        Self::new(flow.scheme_name(), Kind::OAuth2(flow))
    }

    /// OpenID Connect, like FastAPI's `OpenIdConnect`: the docs find how to log in at `url`, the provider's discovery document.
    #[must_use]
    pub fn open_id_connect(url: impl Into<String>) -> Self {
        let url = url.into();
        Self::new("OpenIdConnect", Kind::OpenIdConnect { url })
    }

    /// Lists the scheme under `scheme_name` instead of its default.
    #[must_use]
    pub fn with_scheme_name(mut self, scheme_name: impl Into<String>) -> Self {
        self.scheme_name = scheme_name.into();
        self
    }

    /// Gives the scheme a description in the docs.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[cfg(feature = "openapi")]
    pub(crate) fn scheme_name(&self) -> &str {
        &self.scheme_name
    }

    // the header an API key is read from, when it is not a valid header name
    pub(crate) fn invalid_header(&self) -> Option<&str> {
        match &self.kind {
            Kind::ApiKey(ApiKey {
                location: ApiKeyLocation::Header,
                name,
                header_name: None,
            }) => Some(name),
            _ => None,
        }
    }

    // the name of an API key read from the query
    pub(crate) fn query_api_key(&self) -> Option<&str> {
        match &self.kind {
            Kind::ApiKey(ApiKey {
                location: ApiKeyLocation::Query,
                name,
                ..
            }) => Some(name),
            _ => None,
        }
    }

    // the realm of basic authentication, when it can't go in a header
    pub(crate) fn invalid_realm(&self) -> Option<&str> {
        match &self.kind {
            Kind::HttpBasic { realm } if realm.challenge().is_err() => realm.0.as_deref(),
            _ => None,
        }
    }

    #[cfg(feature = "openapi")]
    // only OAuth2 and OpenID Connect take scopes in a requirement, as OpenAPI 3.0 has it
    pub(crate) fn takes_scopes(&self) -> bool {
        matches!(self.kind, Kind::OAuth2(_) | Kind::OpenIdConnect { .. })
    }

    /// The 401 a route requiring a scheme lists in the docs.
    #[must_use]
    pub fn not_authenticated_response() -> ResponseDescription {
        ResponseDescription::new(StatusCode::UNAUTHORIZED, "Not authenticated")
            .with_schema(HttpError::text_schema())
    }

    /// FastAPI's 401 for a request without the credentials, with the scheme's `WWW-Authenticate` challenge.
    #[must_use]
    pub fn not_authenticated(&self) -> HttpError {
        let challenge = match &self.kind {
            Kind::ApiKey(_) => HeaderValue::from_static("APIKey"),
            // an invalid realm is refused when the route is added
            Kind::HttpBasic { realm } => realm
                .challenge()
                .unwrap_or(HeaderValue::from_static("Basic")),
            Kind::HttpBearer { .. } | Kind::OAuth2(_) | Kind::OpenIdConnect { .. } => {
                HeaderValue::from_static("Bearer")
            }
        };
        HttpError::new(StatusCode::UNAUTHORIZED, "Not authenticated")
            .with_header(WWW_AUTHENTICATE, challenge)
    }

    #[cfg(feature = "openapi")]
    // in the key order of FastAPI's models
    pub(crate) fn json_schema(&self) -> JsonSchema {
        let kind = match self.kind {
            Kind::ApiKey(_) => "apiKey",
            Kind::HttpBasic { .. } | Kind::HttpBearer { .. } => "http",
            Kind::OAuth2(_) => "oauth2",
            Kind::OpenIdConnect { .. } => "openIdConnect",
        };
        let mut schema = entries([("type", kind.into())]);
        if let Some(description) = &self.description {
            schema.insert("description".to_owned(), description.as_str().into());
        }
        let mut insert = |key: &str, value: Value| schema.insert(key.to_owned(), value);
        match &self.kind {
            Kind::ApiKey(key) => {
                insert("in", key.location.as_str().into());
                insert("name", key.name.as_str().into());
            }
            // the realm is only for the challenge, as in FastAPI
            Kind::HttpBasic { .. } => {
                insert("scheme", "basic".into());
            }
            Kind::HttpBearer { bearer_format } => {
                insert("scheme", "bearer".into());
                if let Some(bearer_format) = bearer_format {
                    insert("bearerFormat", bearer_format.as_str().into());
                }
            }
            Kind::OAuth2(flow) => {
                insert("flows", flow.json_schema());
            }
            Kind::OpenIdConnect { url } => {
                insert("openIdConnectUrl", url.as_str().into());
            }
        }
        schema
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "openapi")]
    use serde_json::json;

    use super::*;

    #[cfg(feature = "openapi")]
    fn schema(description: &SecuritySchemeDescription) -> Value {
        Value::Object(description.json_schema())
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_each_kind_of_scheme_as_fastapi_does() {
        assert_eq!(
            schema(&SecuritySchemeDescription::api_key(
                ApiKeyLocation::Cookie,
                "session"
            )),
            json!({ "type": "apiKey", "in": "cookie", "name": "session" })
        );
        assert_eq!(
            schema(&SecuritySchemeDescription::http_basic()),
            json!({ "type": "http", "scheme": "basic" })
        );
        assert_eq!(
            schema(&SecuritySchemeDescription::http_bearer()),
            json!({ "type": "http", "scheme": "bearer" })
        );
        assert_eq!(
            schema(&SecuritySchemeDescription::oauth2_password("token")),
            json!({
                "type": "oauth2",
                "flows": { "password": { "scopes": {}, "tokenUrl": "token" } }
            })
        );
        assert_eq!(
            schema(&SecuritySchemeDescription::open_id_connect(
                "https://example.com/.well-known/openid-configuration"
            )),
            json!({
                "type": "openIdConnect",
                "openIdConnectUrl": "https://example.com/.well-known/openid-configuration"
            })
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn lists_the_bearer_format_after_the_scheme_and_leaves_the_realm_out() {
        let bearer =
            SecuritySchemeDescription::http_bearer_with_format("JWT").with_description("A token");
        let basic = SecuritySchemeDescription::http_basic_with_realm("simple");

        assert_eq!(
            Value::Object(bearer.json_schema()).to_string(),
            r#"{"type":"http","description":"A token","scheme":"bearer","bearerFormat":"JWT"}"#
        );
        assert_eq!(schema(&basic), json!({ "type": "http", "scheme": "basic" }));
    }

    #[test]
    fn challenges_in_the_realm_when_there_is_one() {
        let basic = SecuritySchemeDescription::http_basic_with_realm("simple");

        assert_eq!(
            basic.not_authenticated().headers()[WWW_AUTHENTICATE],
            r#"Basic realm="simple""#
        );
        assert_eq!(basic.invalid_realm(), None);
    }

    #[test]
    fn spots_a_realm_that_cannot_go_in_a_header() {
        let invalid = SecuritySchemeDescription::http_basic_with_realm("a\nb");

        assert_eq!(invalid.invalid_realm(), Some("a\nb"));
        assert_eq!(
            SecuritySchemeDescription::http_basic().invalid_realm(),
            None
        );
        assert_eq!(
            invalid.not_authenticated().headers()[WWW_AUTHENTICATE],
            "Basic"
        );
    }

    #[test]
    fn basic_schemes_the_docs_show_alike_are_one_whatever_their_realms() {
        assert_eq!(
            SecuritySchemeDescription::http_basic_with_realm("a"),
            SecuritySchemeDescription::http_basic_with_realm("b")
        );
        assert_eq!(
            SecuritySchemeDescription::http_basic_with_realm("a"),
            SecuritySchemeDescription::http_basic()
        );
        assert_ne!(
            SecuritySchemeDescription::http_basic_with_realm("a"),
            SecuritySchemeDescription::http_basic().with_description("b")
        );
    }

    #[test]
    fn escapes_quotes_and_backslashes_in_the_realm() {
        let basic = SecuritySchemeDescription::http_basic_with_realm(r#"Bob's "admin" \ area"#);

        assert_eq!(
            basic.not_authenticated().headers()[WWW_AUTHENTICATE],
            r#"Basic realm="Bob's \"admin\" \\ area""#
        );
        assert_eq!(basic.invalid_realm(), None);
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn only_oauth2_and_open_id_connect_take_scopes() {
        let takes = [
            SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x-key"),
            SecuritySchemeDescription::http_basic(),
            SecuritySchemeDescription::http_bearer(),
            SecuritySchemeDescription::oauth2_password("token"),
            SecuritySchemeDescription::oauth2(OAuth2Flow::authorization_code("a", "t")),
            SecuritySchemeDescription::open_id_connect("url"),
        ]
        .map(|scheme| scheme.takes_scopes());

        assert_eq!(takes, [false, false, false, true, true, true]);
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn puts_the_description_after_the_type() {
        let described = SecuritySchemeDescription::api_key(ApiKeyLocation::Query, "key")
            .with_description("A key from the dashboard");

        let keys: Vec<String> = described.json_schema().keys().cloned().collect();

        assert_eq!(keys, ["type", "description", "in", "name"]);
        assert_eq!(
            schema(&described)["description"],
            "A key from the dashboard"
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn names_each_scheme_after_its_fastapi_class_unless_renamed() {
        let names = [
            SecuritySchemeDescription::api_key(ApiKeyLocation::Query, "key"),
            SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "key"),
            SecuritySchemeDescription::api_key(ApiKeyLocation::Cookie, "key"),
            SecuritySchemeDescription::http_basic(),
            SecuritySchemeDescription::http_bearer(),
            SecuritySchemeDescription::oauth2_password("token"),
            SecuritySchemeDescription::oauth2(OAuth2Flow::authorization_code("a", "t")),
            SecuritySchemeDescription::open_id_connect("url"),
            SecuritySchemeDescription::http_basic().with_scheme_name("Admin"),
        ]
        .map(|description| description.scheme_name().to_owned());

        assert_eq!(
            names,
            [
                "APIKeyQuery",
                "APIKeyHeader",
                "APIKeyCookie",
                "HTTPBasic",
                "HTTPBearer",
                "OAuth2PasswordBearer",
                "OAuth2AuthorizationCodeBearer",
                "OpenIdConnect",
                "Admin"
            ]
        );
    }

    #[test]
    fn challenges_with_the_scheme_fastapi_names() {
        let challenges = [
            SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x-key"),
            SecuritySchemeDescription::http_basic(),
            SecuritySchemeDescription::http_bearer(),
            SecuritySchemeDescription::oauth2_password("token"),
            SecuritySchemeDescription::open_id_connect("url"),
        ]
        .map(|description| description.not_authenticated());

        for (error, challenge) in challenges
            .iter()
            .zip(["APIKey", "Basic", "Bearer", "Bearer", "Bearer"])
        {
            assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(error.detail(), "Not authenticated");
            assert_eq!(error.headers()[WWW_AUTHENTICATE], challenge);
        }
    }

    #[test]
    fn describes_the_401_with_a_text_detail() {
        let response = SecuritySchemeDescription::not_authenticated_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        #[cfg(feature = "openapi")]
        assert_eq!(response.description(""), "Not authenticated");
        assert_eq!(response.schema(), Some(&HttpError::text_schema()));
    }

    #[test]
    fn spots_an_api_key_header_that_is_not_a_header_name() {
        let invalid = SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x key");
        let query = SecuritySchemeDescription::api_key(ApiKeyLocation::Query, "x key");
        let valid = SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "X-Key");

        assert_eq!(invalid.invalid_header(), Some("x key"));
        assert_eq!(query.invalid_header(), None);
        assert_eq!(valid.invalid_header(), None);
    }
}
