use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::route_error::RouteError;
use crate::static_files::{StaticFiles, relative_path};

use super::path::decode_segments;

pub(super) struct Mount {
    path: String,
    // decoded, as request segments are compared; none for a mount at the root
    segments: Vec<String>,
    files: Arc<StaticFiles>,
}

impl Mount {
    pub(super) fn new(path: String, files: StaticFiles) -> Result<Self, RouteError> {
        let trimmed = path.strip_suffix('/').unwrap_or(&path);
        let segments: Vec<String> = if trimmed.is_empty() {
            Vec::new()
        } else {
            match decode_segments(trimmed) {
                Ok(segments) => segments
                    .iter()
                    .map(|segment| segment.as_ref().to_owned())
                    .collect(),
                Err(_) => return Err(RouteError::InvalidMountPath { path }),
            }
        };
        if !path.starts_with('/')
            || path.contains(['{', '}'])
            || segments
                .iter()
                .any(|segment| matches!(segment.as_str(), "" | "." | ".."))
        {
            return Err(RouteError::InvalidMountPath { path });
        }
        if !files.has_directory() {
            return Err(RouteError::StaticDirectory {
                path,
                directory: files.directory().to_owned(),
            });
        }
        Ok(Self {
            path: trimmed.to_owned(),
            segments,
            files: Arc::new(files),
        })
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn segments(&self) -> &[String] {
        &self.segments
    }

    pub(super) fn depth(&self) -> usize {
        self.segments.len()
    }

    pub(super) fn has_segments_of(&self, other: &Self) -> bool {
        self.segments == other.segments
    }

    // the file path below the mount, `None` inside it for a path naming no file there
    pub(super) fn find(
        &self,
        segments: &[Cow<'_, str>],
    ) -> Option<(&Arc<StaticFiles>, Option<PathBuf>)> {
        let below = segments.get(self.segments.len()..)?;
        let inside = self
            .segments
            .iter()
            .zip(segments)
            .all(|(own, sent)| own == sent);
        inside.then(|| (&self.files, relative_path(below.iter().map(AsRef::as_ref))))
    }
}

impl fmt::Debug for Mount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = if self.path.is_empty() {
            "/"
        } else {
            &self.path
        };
        write!(formatter, "{path} -> {}", self.files.directory().display())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn mount(path: &str) -> Result<Mount, RouteError> {
        Mount::new(path.to_owned(), StaticFiles::new("static").check_dir(false))
    }

    #[test]
    fn refuses_a_path_without_a_slash_with_a_parameter_or_an_empty_segment() {
        for path in [
            "static",
            "/{name}",
            "/static//files",
            "",
            "//",
            "/static//",
            "/static/..",
            "/./static",
        ] {
            assert_eq!(
                mount(path).err(),
                Some(RouteError::InvalidMountPath {
                    path: path.to_owned()
                }),
                "{path}"
            );
        }
    }

    #[test]
    fn refuses_a_path_with_an_invalid_percent_escape() {
        for path in ["/static%", "/st%zzatic/", "/caf%E9"] {
            assert_eq!(
                mount(path).err(),
                Some(RouteError::InvalidMountPath {
                    path: path.to_owned()
                }),
                "{path}"
            );
        }
        assert!(mount("/caf%C3%A9").is_ok());
    }

    fn find<'mount>(
        mount: &'mount Mount,
        path: &str,
    ) -> Option<(&'mount Arc<StaticFiles>, Option<PathBuf>)> {
        mount.find(&decode_segments(path).unwrap())
    }

    #[test]
    fn finds_the_files_below_its_decoded_path_and_nothing_beside_it() {
        let static_files = mount("/static/").unwrap();
        let root = mount("/").unwrap();

        let below = find(&static_files, "/st%61tic/css/site.css").unwrap();
        assert_eq!(below.1, Some(PathBuf::from("css").join("site.css")));
        assert_eq!(
            find(&static_files, "/static").unwrap().1,
            Some(PathBuf::new())
        );
        assert!(find(&static_files, "/statics/site.css").is_none());
        assert!(find(&static_files, "/").is_none());
        assert_eq!(
            find(&root, "/site.css").unwrap().1,
            Some(PathBuf::from("site.css"))
        );
        assert_eq!(format!("{root:?}"), "/ -> static");
        assert_eq!(format!("{static_files:?}"), "/static -> static");
    }
}
