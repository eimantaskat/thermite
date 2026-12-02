use serde_json::{Map, Value};

/// How an OAuth2 client gets a token, as the docs' Authorize button follows it, with the scopes it can ask for.
///
/// ```
/// use thermite_core::{OAuth2Flow, SecuritySchemeDescription};
///
/// let flow = OAuth2Flow::authorization_code("https://example.com/authorize", "token")
///     .with_refresh_url("refresh")
///     .with_scope("items", "Read items.");
/// let scheme = SecuritySchemeDescription::oauth2(flow);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2Flow {
    grant: Grant,
    refresh_url: Option<String>,
    // each name once, in the order first declared, as `preserve_order` keeps a map
    scopes: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Grant {
    Password {
        token_url: String,
    },
    AuthorizationCode {
        authorization_url: String,
        token_url: String,
    },
}

impl OAuth2Flow {
    fn new(grant: Grant) -> Self {
        Self {
            grant,
            refresh_url: None,
            scopes: Map::new(),
        }
    }

    /// The password flow of FastAPI's `OAuth2PasswordBearer`: the client posts a username and password to `token_url`.
    #[must_use]
    pub fn password(token_url: impl Into<String>) -> Self {
        Self::new(Grant::Password {
            token_url: token_url.into(),
        })
    }

    /// The authorization code flow of FastAPI's `OAuth2AuthorizationCodeBearer`: the user logs in at `authorization_url`, and the client trades the code for a token at `token_url`.
    #[must_use]
    pub fn authorization_code(
        authorization_url: impl Into<String>,
        token_url: impl Into<String>,
    ) -> Self {
        Self::new(Grant::AuthorizationCode {
            authorization_url: authorization_url.into(),
            token_url: token_url.into(),
        })
    }

    /// Where the client gets a new token, FastAPI's `refreshUrl`.
    #[must_use]
    pub fn with_refresh_url(mut self, refresh_url: impl Into<String>) -> Self {
        self.refresh_url = Some(refresh_url.into());
        self
    }

    /// A scope the client can ask for, with what it allows, one entry of FastAPI's `scopes`; a name given again keeps its place and takes the new description.
    #[must_use]
    pub fn with_scope(mut self, name: impl Into<String>, description: impl Into<String>) -> Self {
        self.scopes
            .insert(name.into(), Value::String(description.into()));
        self
    }

    pub(super) fn scheme_name(&self) -> &'static str {
        match self.grant {
            Grant::Password { .. } => "OAuth2PasswordBearer",
            Grant::AuthorizationCode { .. } => "OAuth2AuthorizationCodeBearer",
        }
    }

    #[cfg(feature = "openapi")]
    // `flows` in the key order of FastAPI's models: the refresh URL and scopes come first
    pub(super) fn json_schema(&self) -> Value {
        let mut flow = Map::new();
        if let Some(refresh_url) = &self.refresh_url {
            flow.insert("refreshUrl".to_owned(), refresh_url.as_str().into());
        }
        flow.insert("scopes".to_owned(), Value::Object(self.scopes.clone()));
        let grant = match &self.grant {
            Grant::Password { token_url } => {
                flow.insert("tokenUrl".to_owned(), token_url.as_str().into());
                "password"
            }
            Grant::AuthorizationCode {
                authorization_url,
                token_url,
            } => {
                flow.insert(
                    "authorizationUrl".to_owned(),
                    authorization_url.as_str().into(),
                );
                flow.insert("tokenUrl".to_owned(), token_url.as_str().into());
                "authorizationCode"
            }
        };
        let mut flows = Map::new();
        flows.insert(grant.to_owned(), Value::Object(flow));
        Value::Object(flows)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "openapi")]
    use serde_json::json;

    use super::*;

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_each_flow_as_fastapi_does() {
        let password = OAuth2Flow::password("token")
            .with_refresh_url("refresh")
            .with_scope("me", "Read me");
        let code = OAuth2Flow::authorization_code("authorize", "token")
            .with_scope("me", "Read me")
            .with_scope("items", "Read items");

        assert_eq!(
            password.json_schema().to_string(),
            json!({"password": {"refreshUrl": "refresh", "scopes": {"me": "Read me"}, "tokenUrl": "token"}})
                .to_string()
        );
        assert_eq!(
            code.json_schema().to_string(),
            json!({"authorizationCode": {
                "scopes": {"me": "Read me", "items": "Read items"},
                "authorizationUrl": "authorize",
                "tokenUrl": "token"
            }})
            .to_string()
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn a_scope_given_again_keeps_its_place_with_the_new_description() {
        let flow = OAuth2Flow::password("token")
            .with_scope("me", "Read me")
            .with_scope("items", "Read items")
            .with_scope("me", "Read yourself");

        assert_eq!(
            flow.json_schema()["password"]["scopes"].to_string(),
            r#"{"me":"Read yourself","items":"Read items"}"#
        );
    }

    #[test]
    fn names_the_scheme_after_the_flow() {
        assert_eq!(
            OAuth2Flow::password("token").scheme_name(),
            "OAuth2PasswordBearer"
        );
        assert_eq!(
            OAuth2Flow::authorization_code("authorize", "token").scheme_name(),
            "OAuth2AuthorizationCodeBearer"
        );
    }
}
