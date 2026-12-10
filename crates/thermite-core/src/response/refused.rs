use http::header::CONNECTION;
use http::{HeaderValue, StatusCode};

#[cfg(feature = "multipart")]
use super::internal_server_error;
use crate::handler::Response;
use crate::http_error::HttpError;
use crate::request_body::BodyRefusal;

// the same refusal answers the same way, whether the server or the router read the body
pub(crate) fn body_refused(refusal: BodyRefusal) -> Response {
    match refusal {
        BodyRefusal::TooLarge => {
            HttpError::new(StatusCode::PAYLOAD_TOO_LARGE, "Content Too Large").into_response()
        }
        BodyRefusal::TimedOut => {
            let mut response =
                HttpError::new(StatusCode::REQUEST_TIMEOUT, "Request Timeout").into_response();
            // the rest of the body may still be on its way, so the connection can't carry another request
            response
                .headers_mut()
                .insert(CONNECTION, HeaderValue::from_static("close"));
            response
        }
        BodyRefusal::Unreadable => {
            HttpError::new(StatusCode::BAD_REQUEST, "Bad Request").into_response()
        }
        #[cfg(feature = "multipart")]
        BodyRefusal::DiskFull => service_unavailable(),
        #[cfg(feature = "multipart")]
        BodyRefusal::DiskFailed => internal_server_error(),
    }
}

pub(crate) fn service_unavailable() -> Response {
    HttpError::new(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_each_refusal_with_its_own_status() {
        let statuses = [
            (BodyRefusal::TooLarge, StatusCode::PAYLOAD_TOO_LARGE),
            (BodyRefusal::TimedOut, StatusCode::REQUEST_TIMEOUT),
            (BodyRefusal::Unreadable, StatusCode::BAD_REQUEST),
            #[cfg(feature = "multipart")]
            (BodyRefusal::DiskFull, StatusCode::SERVICE_UNAVAILABLE),
            #[cfg(feature = "multipart")]
            (BodyRefusal::DiskFailed, StatusCode::INTERNAL_SERVER_ERROR),
        ];
        for (refusal, status) in statuses {
            assert_eq!(body_refused(refusal).status(), status, "{refusal}");
        }
        assert_eq!(
            body_refused(BodyRefusal::TimedOut).headers()[CONNECTION],
            "close"
        );
        assert_eq!(
            body_refused(BodyRefusal::Unreadable).body().as_bytes(),
            Some(&bytes::Bytes::from_static(br#"{"detail":"Bad Request"}"#))
        );
    }
}
