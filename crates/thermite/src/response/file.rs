use std::path::PathBuf;
use std::sync::Arc;

use http::StatusCode;
use thermite_core::{FileResponse, Response, attach_error};

use super::{IntoResponse, internal_server_error};

// looked up after the handler returns, since a range or a HEAD answer needs the request
#[derive(Clone)]
struct PendingFile(FileResponse);

// what the 500 of a FileResponse no handler sent answers, so the log names the file
#[derive(Debug, thiserror::Error)]
#[error(
    "the FileResponse for {} was not sent: only a handler, a rejection or an exception handler can send a file",
    path.display()
)]
struct UnsentFile {
    path: PathBuf,
}

// a 500 wherever nothing sends it, such as from a middleware, which would need the request kept
impl IntoResponse for FileResponse {
    fn into_response(self) -> Response {
        let mut response = internal_server_error();
        let unsent = UnsentFile {
            path: self.path().to_owned(),
        };
        attach_error(&mut response, Arc::new(unsent));
        response.extensions_mut().insert(PendingFile(self));
        response
    }
}

// the status of a `(StatusCode, FileResponse)` pair goes to the file, whose placeholder is a 500
pub(super) fn with_pending_status(response: &mut Response, status: StatusCode) -> bool {
    let Some(PendingFile(file)) = response.extensions_mut().remove::<PendingFile>() else {
        return false;
    };
    response
        .extensions_mut()
        .insert(PendingFile(file.with_status(status)));
    true
}

pub(crate) async fn send_file<RequestBody: Sync>(
    request: &http::Request<RequestBody>,
    mut response: Response,
) -> Response {
    match response.extensions_mut().remove::<PendingFile>() {
        Some(PendingFile(file)) => file.respond(request).await,
        None => response,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;
    use thermite_core::{Request, response_error};

    use super::*;

    #[tokio::test]
    async fn sends_the_file_once_the_request_is_at_hand() {
        let path =
            std::env::temp_dir().join(format!("thermite-pending-{}.txt", std::process::id()));
        std::fs::write(&path, "pending").unwrap();
        let request = Request::new(Bytes::new());

        let pending = FileResponse::new(&path).into_response();
        let unsent = pending.status();
        let unsent_error = response_error(&pending).unwrap().to_string();
        let sent = send_file(&request, pending).await;
        let other = send_file(&request, StatusCode::ACCEPTED.into_response()).await;
        let status = sent.status();
        let sent_error = response_error(&sent).is_some();
        let body = sent.into_body().into_bytes().await.unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(unsent, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            unsent_error.starts_with("the FileResponse for "),
            "{unsent_error}"
        );
        assert_eq!(status, StatusCode::OK);
        assert!(!sent_error);
        assert_eq!(body, "pending");
        assert_eq!(other.status(), StatusCode::ACCEPTED);
    }
}
