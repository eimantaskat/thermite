use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use http::{HeaderValue, StatusCode};

use super::found_file::FoundFile;
use super::media_type;
use crate::handler::Response;
use crate::parse::percent_encode;
use crate::response::{attach_error, internal_server_error};

/// Starlette's `FileResponse`: a file sent from disk, as a handler answers with it.
///
/// It has the `ETag`, `Last-Modified`, `X-Content-Type-Options: nosniff` and range answers of
/// `StaticFiles`, but, as in Starlette, never a `304`: `If-None-Match` and `If-Modified-Since`
/// are left to `StaticFiles`. It needs no feature, where `StaticFiles` needs `static-files`.
/// The media type is guessed from the file name.
///
/// ```no_run
/// use thermite_core::{FileResponse, Request, Response};
///
/// async fn report(request: &Request) -> Response {
///     FileResponse::new("reports/2026.pdf")
///         .filename("report.pdf")
///         .respond(request)
///         .await
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResponse {
    path: PathBuf,
    status: StatusCode,
    media_type: Option<HeaderValue>,
    disposition: Option<Disposition>,
}

// a Content-Disposition is sent only with a name, so whether to show the file comes with it
#[derive(Debug, Clone, PartialEq, Eq)]
enum Disposition {
    Attachment(String),
    Inline(String),
}

/// Why a [`FileResponse`] answered with a 500, attached to it for an exception handler to find.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FileError {
    /// Nothing is at the path.
    #[error("File at path {} does not exist.", path.display())]
    NotFound {
        /// The path the response was made for.
        path: PathBuf,
    },
    /// The path names a directory or something else that is not a file.
    #[error("File at path {} is not a file.", path.display())]
    NotAFile {
        /// The path the response was made for.
        path: PathBuf,
    },
    /// The file could not be looked up, such as for lack of permission.
    #[error("could not look up the file at path {}: {source}", path.display())]
    Unreadable {
        /// The path the response was made for.
        path: PathBuf,
        /// What the system answered.
        source: io::Error,
    },
}

impl FileResponse {
    /// The file at `path`, which is looked up only when the response is sent.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            status: StatusCode::OK,
            media_type: None,
            disposition: None,
        }
    }

    /// Asks the browser to save the file as `filename`, with `Content-Disposition: attachment`, whose extension also gives the media type.
    ///
    /// A name of anything other than letters, digits, `_.-~` and `/` is percent-encoded, and sent as `filename*=utf-8''...`, as Starlette sends it.
    #[must_use]
    pub fn filename(mut self, filename: impl Into<String>) -> Self {
        self.disposition = Some(Disposition::Attachment(filename.into()));
        self
    }

    /// Asks the browser to show the file rather than save it, `Content-Disposition: inline`, under `filename` if it is saved after all.
    ///
    /// The name is written as [`filename`](Self::filename) writes it, and gives the media type too.
    #[must_use]
    pub fn inline(mut self, filename: impl Into<String>) -> Self {
        self.disposition = Some(Disposition::Inline(filename.into()));
        self
    }

    /// Answers with `status` instead of 200, such as a 404 for an error page; as in Starlette, only a 200 answers a range request.
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// Sends `media_type` instead of the one guessed; as in Starlette, a `text/` type without a charset gets `; charset=utf-8`.
    #[must_use]
    pub fn media_type(mut self, media_type: HeaderValue) -> Self {
        self.media_type = Some(media_type);
        self
    }

    /// The path the file is read from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Looks the file up and answers `request` with it, a range of it, or for `HEAD` its headers only.
    ///
    /// Only the request's method and headers are read, so its body may be of any type, such as
    /// none for a request's head kept apart from its body.
    ///
    /// A missing file, or a path that is not a file, answers a 500 with a [`FileError`] attached, as Starlette raises a `RuntimeError`.
    pub async fn respond<RequestBody: Sync>(
        self,
        request: &http::Request<RequestBody>,
    ) -> Response {
        let metadata = match tokio::fs::metadata(&self.path).await {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return self.failed(|path| FileError::NotAFile { path }),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return self.failed(|path| FileError::NotFound { path });
            }
            Err(source) => return self.failed(|path| FileError::Unreadable { path, source }),
        };
        let disposition = self
            .disposition
            .as_ref()
            .and_then(Disposition::to_header_value);
        let media_type = self.media_type.map(with_charset).or_else(|| {
            self.disposition
                .as_ref()
                .map(|disposition| media_type::guess(Path::new(disposition.filename())))
        });
        FoundFile::new(self.path, &metadata, self.status)
            .unconditional(media_type, disposition)
            .respond(request)
    }

    fn failed(&self, error: impl FnOnce(PathBuf) -> FileError) -> Response {
        let mut response = internal_server_error();
        attach_error(&mut response, Arc::new(error(self.path.clone())));
        response
    }
}

impl Disposition {
    fn filename(&self) -> &str {
        match self {
            Self::Attachment(filename) | Self::Inline(filename) => filename,
        }
    }

    // Starlette's: `filename="..."` when quoting leaves the name as it is
    fn to_header_value(&self) -> Option<HeaderValue> {
        let filename = self.filename();
        let kind = match self {
            Self::Attachment(_) => "attachment",
            Self::Inline(_) => "inline",
        };
        let quoted = percent_encode(filename, "/");
        let disposition = if quoted == filename {
            format!("{kind}; filename=\"{filename}\"")
        } else {
            format!("{kind}; filename*=utf-8''{quoted}")
        };
        // a percent-encoded name is visible ASCII, which a header always holds
        HeaderValue::from_str(&disposition).ok()
    }
}

fn with_charset(media_type: HeaderValue) -> HeaderValue {
    let Ok(text) = media_type.to_str() else {
        return media_type;
    };
    if text.starts_with("text/") && !text.to_ascii_lowercase().contains("charset=") {
        HeaderValue::from_str(&format!("{text}; charset=utf-8")).unwrap_or(media_type)
    } else {
        media_type
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs;

    use bytes::Bytes;
    use http::header::{
        CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_NONE_MATCH, RANGE,
        X_CONTENT_TYPE_OPTIONS,
    };
    use http::{Method, Request as HttpRequest};

    use super::*;
    use crate::handler::Request;
    use crate::response::response_error;

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new(name: &str) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "thermite-file-response-{name}-{}",
                std::process::id()
            ));
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("notes.txt"), "0123456789").unwrap();
            Self(directory)
        }

        fn file(&self) -> PathBuf {
            self.0.join("notes.txt")
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn request(method: Method, headers: &[(http::HeaderName, &str)]) -> Request {
        let mut request = HttpRequest::builder().method(method).uri("/file");
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        request.body(Bytes::new()).unwrap()
    }

    fn get() -> Request {
        request(Method::GET, &[])
    }

    async fn body(response: Response) -> Vec<u8> {
        response.into_body().into_bytes().await.unwrap().to_vec()
    }

    #[tokio::test]
    async fn sends_the_file_with_the_media_type_its_name_gives() {
        let directory = TemporaryDirectory::new("whole");

        let response = FileResponse::new(directory.file()).respond(&get()).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert!(response.headers().get(CONTENT_DISPOSITION).is_none());
        assert_eq!(body(response).await, b"0123456789");
    }

    #[tokio::test]
    async fn answers_a_range_but_never_a_304() {
        let directory = TemporaryDirectory::new("range");
        let file = FileResponse::new(directory.file());
        let whole = file.clone().respond(&get()).await;
        let etag = whole.headers()[ETAG].to_str().unwrap().to_owned();

        let matching = file
            .clone()
            .respond(&request(Method::GET, &[(IF_NONE_MATCH, &etag)]))
            .await;
        let range = file
            .respond(&request(Method::GET, &[(RANGE, "bytes=2-4")]))
            .await;

        assert_eq!(matching.status(), StatusCode::OK);
        assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(range.headers()[CONTENT_RANGE], "bytes 2-4/10");
        assert_eq!(body(range).await, b"234");
    }

    #[tokio::test]
    async fn a_refused_range_is_not_sniffed_either() {
        let directory = TemporaryDirectory::new("refused-range");
        let file = FileResponse::new(directory.file());

        let malformed = file
            .clone()
            .respond(&request(Method::GET, &[(RANGE, "lines=1-2")]))
            .await;
        let past_the_end = file
            .respond(&request(Method::GET, &[(RANGE, "bytes=10-")]))
            .await;

        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        assert_eq!(past_the_end.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        for response in [malformed, past_the_end] {
            assert_eq!(response.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
        }
    }

    #[tokio::test]
    async fn answers_head_with_the_headers_only() {
        let directory = TemporaryDirectory::new("head");

        let response = FileResponse::new(directory.file())
            .respond(&request(Method::HEAD, &[]))
            .await;

        assert_eq!(response.headers()["content-length"], "10");
        assert_eq!(body(response).await, b"");
    }

    #[tokio::test]
    async fn names_the_file_to_save_as_starlette_does() {
        let directory = TemporaryDirectory::new("named");
        let respond = |file: FileResponse| async move {
            let response = file.respond(&get()).await;
            let header = |name| response.headers()[name].to_str().unwrap().to_owned();
            (header(CONTENT_DISPOSITION), header(CONTENT_TYPE))
        };

        let plain = respond(FileResponse::new(directory.file()).filename("a.pdf")).await;
        let quoted = respond(FileResponse::new(directory.file()).filename("a \"b\".pdf")).await;
        let inline = respond(FileResponse::new(directory.file()).inline("naïve.pdf")).await;

        assert_eq!(
            plain,
            (
                "attachment; filename=\"a.pdf\"".to_owned(),
                "application/pdf".to_owned()
            )
        );
        assert_eq!(quoted.0, "attachment; filename*=utf-8''a%20%22b%22.pdf");
        assert_eq!(inline.0, "inline; filename*=utf-8''na%C3%AFve.pdf");
    }

    #[tokio::test]
    async fn a_media_type_given_replaces_the_guess_and_gets_a_charset_if_text() {
        let directory = TemporaryDirectory::new("media");
        let media_type = |given: &'static str| {
            let file =
                FileResponse::new(directory.file()).media_type(HeaderValue::from_static(given));
            async move { file.respond(&get()).await.headers()[CONTENT_TYPE].clone() }
        };

        assert_eq!(media_type("text/csv").await, "text/csv; charset=utf-8");
        assert_eq!(
            media_type("text/csv; Charset=latin-1").await,
            "text/csv; Charset=latin-1"
        );
        assert_eq!(
            media_type("application/x-notes").await,
            "application/x-notes"
        );
        assert_eq!(
            with_charset(HeaderValue::from_bytes(b"text/\xe9").unwrap()),
            HeaderValue::from_bytes(b"text/\xe9").unwrap()
        );
    }

    #[tokio::test]
    async fn a_missing_path_or_a_directory_answers_a_500_with_the_error_attached() {
        let directory = TemporaryDirectory::new("missing");

        let missing = FileResponse::new(directory.0.join("nope"))
            .respond(&get())
            .await;
        let folder = FileResponse::new(&directory.0).respond(&get()).await;

        assert_eq!(missing.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let missing_error = response_error(&missing).unwrap().to_string();
        assert!(
            missing_error.starts_with("File at path "),
            "{missing_error}"
        );
        assert!(
            missing_error.ends_with("nope does not exist."),
            "{missing_error}"
        );
        assert_eq!(folder.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let folder_error = response_error(&folder).unwrap();
        assert!(matches!(
            folder_error.downcast_ref(),
            Some(FileError::NotAFile { path }) if *path == directory.0
        ));
    }

    #[tokio::test]
    async fn a_path_that_cannot_be_looked_up_answers_a_500_naming_why() {
        let response = FileResponse::new("\0").respond(&get()).await;

        let error = response_error(&response).unwrap();
        assert!(matches!(
            error.downcast_ref(),
            Some(FileError::Unreadable { .. })
        ));
        assert!(
            error
                .to_string()
                .starts_with("could not look up the file at path")
        );
    }

    #[tokio::test]
    async fn answers_with_the_status_given_and_then_the_whole_file() {
        let directory = TemporaryDirectory::new("status");

        let response = FileResponse::new(directory.file())
            .with_status(StatusCode::NOT_FOUND)
            .respond(&request(Method::GET, &[(RANGE, "bytes=2-4")]))
            .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body(response).await, b"0123456789");
    }

    #[test]
    fn keeps_the_path() {
        assert_eq!(FileResponse::new("a.txt").path(), Path::new("a.txt"));
    }
}
