use std::time::{Duration, Instant};

use http::header::CONTENT_LENGTH;
use http::{HeaderMap, Method, StatusCode, Uri, Version};
use tracing::{Level, Span};

use crate::connection::Peer;

const TARGET: &str = "thermite::access";

// who asked for what, the status, how long the response took to its last chunk and whether it was all sent;
// written when dropped, so a request cut off before its response is logged too, without a status
pub(super) struct AccessLog {
    client: Peer,
    method: Method,
    uri: Uri,
    version: Version,
    started: Instant,
    response: Option<Responded>,
    complete: bool,
    // the request's span when it has one, so the line carries its ID
    span: Span,
}

struct Responded {
    status: StatusCode,
    declared_length: Option<u64>,
}

impl AccessLog {
    // None when no subscriber wants the event, so the copies and the clock are skipped too
    pub(super) fn start<Body>(
        client: Peer,
        request: &http::Request<Body>,
        span: &Span,
    ) -> Option<Self> {
        let wanted = tracing::enabled!(
            target: TARGET,
            Level::INFO,
            { client, method, path, version, status, duration_ms, complete }
        );
        wanted.then(|| Self {
            client,
            method: request.method().clone(),
            uri: request.uri().clone(),
            version: request.version(),
            started: Instant::now(),
            response: None,
            complete: false,
            span: span.clone(),
        })
    }

    pub(super) fn responded(&mut self, status: StatusCode, headers: &HeaderMap) {
        let declared_length = headers
            .get(CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok())
            .and_then(|length| length.parse().ok());
        self.response = Some(Responded {
            status,
            declared_length,
        });
    }

    // hyper stops asking a body for more once its Content-Length is sent, so that counts as its end too
    pub(super) fn body_done(mut self, ended: bool, sent: u64) {
        self.complete = self.response.as_ref().is_some_and(|response| {
            ended
                || response.declared_length == Some(sent)
                || self.method == Method::HEAD
                || has_no_body(response.status)
        });
    }
}

// a 1xx, 204 or 304 has no body to send, so its head is all of it
fn has_no_body(status: StatusCode) -> bool {
    status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
}

impl Drop for AccessLog {
    fn drop(&mut self) {
        tracing::info!(
            target: TARGET,
            parent: &self.span,
            client = %self.client,
            method = %self.method,
            path = %self.uri,
            version = ?self.version,
            status = self.response.as_ref().map(|response| response.status.as_u16()),
            duration_ms = milliseconds(self.started.elapsed()),
            complete = self.complete,
            "request"
        );
    }
}

// to the microsecond, so the number prints at most three decimals
fn milliseconds(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_milliseconds_to_the_microsecond() {
        for (duration, expected) in [
            (Duration::from_nanos(30_920_441_999), "30920.442"),
            (Duration::from_nanos(1_499), "0.001"),
            (Duration::from_nanos(499), "0"),
            (Duration::from_millis(12), "12"),
            (Duration::from_secs(4_000_000), "4000000000"),
        ] {
            assert_eq!(milliseconds(duration).to_string(), expected, "{duration:?}");
        }
    }
}
