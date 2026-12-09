use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use http::header::{ALLOW, LOCATION};
use http::{HeaderValue, Method, StatusCode};

use super::found_file::FoundFile;
use super::lookup::{HiddenFiles, Symlinks, lookup};
use crate::body::Body;
use crate::handler::{Request, Response};
use crate::http_error::HttpError;
use crate::response::internal_server_error;

/// Starlette's `StaticFiles`: the files of a directory, served under the path it is mounted at.
///
/// Files are served with `ETag`, `Last-Modified` and `X-Content-Type-Options: nosniff`, and answer
/// conditional and range requests. A path with a name starting with a dot, such as `/.env` or
/// `/.git/config`, answers 404, except `.well-known` at the top of the directory, unless
/// [`serve_hidden_files`](Self::serve_hidden_files) is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticFiles {
    directory: PathBuf,
    html: bool,
    check_dir: bool,
    symlinks: Symlinks,
    hidden_files: HiddenFiles,
}

enum Found {
    File(FoundFile),
    // a directory holding an index.html, asked for without the trailing slash its links need
    Directory,
    Nothing,
}

impl StaticFiles {
    /// The files of `directory`, which must exist when the mount is added.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            html: false,
            check_dir: true,
            symlinks: Symlinks::Inside,
            hidden_files: HiddenFiles::Refused,
        }
    }

    /// HTML mode: a directory answers its `index.html`, and a missing file the directory's `404.html`.
    #[must_use]
    pub fn html(mut self, html: bool) -> Self {
        self.html = html;
        self
    }

    /// Whether adding the mount checks that the directory exists; off for a directory created after the app is built.
    #[must_use]
    pub fn check_dir(mut self, check_dir: bool) -> Self {
        self.check_dir = check_dir;
        self
    }

    /// Whether a symlink in the directory is served wherever it points, rather than only inside the directory.
    #[must_use]
    pub fn follow_symlink(mut self, follow_symlink: bool) -> Self {
        self.symlinks = Symlinks::from_follow(follow_symlink);
        self
    }

    /// Whether a file or directory whose name starts with a dot is served, which it is not by default.
    ///
    /// Off, such a path answers 404 whatever it holds, so a `.env` or a `.git` directory left in
    /// the served directory stays private, and so does a symbolic link or Windows junction to one
    /// inside the directory, or a Windows short name for one. A link
    /// [followed](Self::follow_symlink) out of the directory answers 404 when a name on the real
    /// path of its target starts with a dot, counting only the names below the deepest directory
    /// that path shares with the served directory's own; the links it passes through on the way
    /// are not checked. A hard link can't be told apart from its file.
    /// `.well-known` at the top of the directory is served either way.
    #[must_use]
    pub fn serve_hidden_files(mut self, serve_hidden_files: bool) -> Self {
        self.hidden_files = HiddenFiles::from_serve(serve_hidden_files);
        self
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    // blocking, but asked once when mounted, as Starlette asks when it is built
    pub(crate) fn has_directory(&self) -> bool {
        !self.check_dir || self.directory.is_dir()
    }

    // a path climbing out finds nothing, so in html mode it gets the 404 page as in Starlette
    fn find(&self, relative: Option<&Path>, trailing_slash: bool) -> io::Result<Found> {
        let find = |path: &Path| lookup(&self.directory, path, self.symlinks, self.hidden_files);
        let found = match relative {
            Some(relative) => find(relative)?.map(|found| (relative, found)),
            None => None,
        };
        match found {
            Some((_, (path, metadata))) if metadata.is_file() => {
                return Ok(Found::File(FoundFile::new(path, &metadata, StatusCode::OK)));
            }
            Some((relative, (_, metadata))) if metadata.is_dir() && self.html => {
                if let Some((path, metadata)) = find(&relative.join("index.html"))?
                    && metadata.is_file()
                {
                    return Ok(if trailing_slash {
                        Found::File(FoundFile::new(path, &metadata, StatusCode::OK))
                    } else {
                        Found::Directory
                    });
                }
            }
            _ => {}
        }
        if self.html
            && let Some((path, metadata)) = find(Path::new("404.html"))?
            && metadata.is_file()
        {
            return Ok(Found::File(FoundFile::new(
                path,
                &metadata,
                StatusCode::NOT_FOUND,
            )));
        }
        Ok(Found::Nothing)
    }
}

// `relative` is `None` for a path that names no file inside the directory
pub(crate) async fn respond(
    files: &Arc<StaticFiles>,
    request: &Request,
    relative: Option<PathBuf>,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return HttpError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
            .with_header(ALLOW, HeaderValue::from_static("GET, HEAD"))
            .into_response();
    }
    let trailing_slash = request.uri().path().ends_with('/');
    let files = Arc::clone(files);
    // the lookup cannot panic, so the task fails only when the runtime shuts down
    let Ok(found) =
        tokio::task::spawn_blocking(move || files.find(relative.as_deref(), trailing_slash)).await
    else {
        return internal_server_error();
    };
    match found {
        Ok(Found::File(file)) => file.respond(request),
        Ok(Found::Directory) => redirect_to_directory(request),
        Ok(Found::Nothing) => not_found(),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            HttpError::new(StatusCode::UNAUTHORIZED, "Unauthorized").into_response()
        }
        Err(error) => {
            tracing::error!("could not look up a static file: {error}");
            internal_server_error()
        }
    }
}

fn not_found() -> Response {
    HttpError::new(StatusCode::NOT_FOUND, "Not Found").into_response()
}

// a path relative to the host, its leading slashes collapsed, since `//docs/` would name the host `docs`
fn redirect_to_directory(request: &Request) -> Response {
    let uri = request.uri();
    let path = uri.path().trim_start_matches(['/', '\\']);
    let location = match uri.query() {
        Some(query) => format!("/{path}/?{query}"),
        None => format!("/{path}/"),
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::TEMPORARY_REDIRECT;
    // a URI path and query are visible ASCII, so this always succeeds
    if let Ok(location) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(LOCATION, location);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_setting_turned_on_and_off_again_is_its_default() {
        let files = StaticFiles::new("static");

        assert_eq!(
            files
                .clone()
                .follow_symlink(true)
                .follow_symlink(false)
                .serve_hidden_files(true)
                .serve_hidden_files(false),
            files
        );
    }
}
