use thermite_core::{RouteError, StaticFiles};

// checked as it is nested, since the joined path could no longer tell a missing slash from a prefix
#[derive(Debug)]
pub(crate) struct Mount {
    pub(crate) path: String,
    pub(crate) files: StaticFiles,
    pub(crate) invalid: Option<RouteError>,
}

impl Mount {
    pub(super) fn nest_in(mut self, prefix: &str) -> Self {
        if prefix.is_empty() || self.invalid.is_some() {
            return self;
        }
        if !self.path.starts_with('/') {
            self.invalid = Some(RouteError::InvalidMountPath {
                path: self.path.clone(),
            });
            return self;
        }
        if !prefix.starts_with('/') || prefix.ends_with('/') {
            self.invalid = Some(RouteError::InvalidPrefix {
                prefix: prefix.to_owned(),
                path: self.path.clone(),
            });
        }
        self.path.insert_str(0, prefix);
        self
    }
}
