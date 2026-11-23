use std::sync::Arc;

// the prefix a proxy strips, shared by every request of a server; never empty, starting with `/` and not ending with one
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RootPath(Arc<str>);

impl RootPath {
    // None for a root path that is only slashes or nothing, which is no prefix at all
    pub(crate) fn new(path: &str) -> Option<Self> {
        let trimmed = path.trim_matches('/');
        (!trimmed.is_empty()).then(|| Self(format!("/{trimmed}").into()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn add_to<Body>(&self, request: &mut http::Request<Body>) {
        request.extensions_mut().insert(self.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_one_slash_and_ends_without_one() {
        for (given, expected) in [
            ("/api/v1", Some("/api/v1")),
            ("api/v1/", Some("/api/v1")),
            ("//api//", Some("/api")),
            ("/", None),
            ("", None),
        ] {
            assert_eq!(
                RootPath::new(given).as_ref().map(RootPath::as_str),
                expected,
                "{given}"
            );
        }
    }
}
