use serde_json::{Map, Value};

use super::info::optional_entries;

const SERVERS: &str = "servers";

/// A URL the API is served at, an entry of FastAPI's `servers`, which Swagger UI offers to send requests to.
///
/// ```
/// use thermite_core::ApiServer;
///
/// let staging = ApiServer::new("https://stag.example.com").description("Staging environment");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiServer {
    url: String,
    description: Option<String>,
}

impl ApiServer {
    /// A server at `url`, a whole URL or a path relative to where the document is served.
    ///
    /// With Swagger UI served, a whole URL must be `http` or `https` with a plain host, or the
    /// app does not start. One with a `{variable}` in its host is listed, but Swagger UI is not
    /// allowed to reach it, since its origin is only known once filled in.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            description: None,
        }
    }

    /// A description of the server, in Markdown.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub(super) fn to_json(&self) -> Value {
        let url = Some(self.url.clone());
        Value::Object(optional_entries([
            ("url", &url),
            ("description", &self.description),
        ]))
    }
}

// FastAPI's openapi route: the root path first among the servers, unless one already has its URL
pub(super) fn with_root_path_server(document: &Value, root_path: &str) -> Value {
    let Value::Object(entries) = document else {
        return document.clone();
    };
    let root_server = Value::Object(Map::from_iter([("url".to_owned(), root_path.into())]));
    let mut served = Map::new();
    for (key, value) in entries {
        match (key.as_str(), value) {
            (SERVERS, Value::Array(servers)) => {
                let listed = servers
                    .iter()
                    .any(|server| server.get("url").and_then(Value::as_str) == Some(root_path));
                let servers = (!listed)
                    .then(|| root_server.clone())
                    .into_iter()
                    .chain(servers.iter().cloned())
                    .collect();
                served.insert(key.clone(), Value::Array(servers));
            }
            ("info", _) if !entries.contains_key(SERVERS) => {
                served.insert(key.clone(), value.clone());
                served.insert(SERVERS.to_owned(), Value::Array(vec![root_server.clone()]));
            }
            _ => {
                served.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(served)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn writes_the_url_then_any_description() {
        assert_eq!(ApiServer::new("/v1").to_json(), json!({ "url": "/v1" }));
        assert_eq!(
            ApiServer::new("https://a.example.com")
                .description("A")
                .to_json()
                .to_string(),
            r#"{"url":"https://a.example.com","description":"A"}"#
        );
    }

    #[test]
    fn puts_the_root_path_first_after_the_info() {
        let without = json!({ "openapi": "3.1.0", "info": {}, "paths": {} });
        let with = json!({ "openapi": "3.1.0", "info": {}, "servers": [{ "url": "https://a" }], "paths": {} });

        assert_eq!(
            with_root_path_server(&without, "/api").to_string(),
            r#"{"openapi":"3.1.0","info":{},"servers":[{"url":"/api"}],"paths":{}}"#
        );
        assert_eq!(
            with_root_path_server(&with, "/api")["servers"],
            json!([{ "url": "/api" }, { "url": "https://a" }])
        );
        assert_eq!(
            with_root_path_server(&with, "https://a")["servers"],
            json!([{ "url": "https://a" }])
        );
        assert_eq!(with_root_path_server(&json!([]), "/api"), json!([]));
    }
}
