use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{Instrument, Span};

use super::access::AccessLog;
use super::idle::ConnectionPhase;
use super::panic::poll_catching_panics;
use super::tasks::ResponseTasks;
use crate::background::Task;
use crate::body::{Body, BoxError};

// hyper drops the body once it has written the response, even one it sends without a body, so the connection is idle from then
pub(super) struct ResponseBody {
    body: Body,
    tasks: Option<ResponseTasks>,
    sent: UnboundedSender<Task>,
    phase: ConnectionPhase,
    access: Option<AccessLog>,
    ended: bool,
    written: u64,
    // the request's, entered while the body is read and given to its tasks
    span: Span,
}

impl ResponseBody {
    pub(super) fn new(
        body: Body,
        tasks: Option<ResponseTasks>,
        sent: UnboundedSender<Task>,
        phase: ConnectionPhase,
        access: Option<AccessLog>,
        span: Span,
    ) -> Self {
        Self {
            body,
            tasks,
            sent,
            phase,
            access,
            ended: false,
            written: 0,
            span,
        }
    }
}

impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = BoxError;

    // an error or a panic in the stream makes hyper close the connection, the response being cut short
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let this = self.get_mut();
        let _entered = this.span.enter();
        let polled = poll_catching_panics(&mut this.body, cx);
        match &polled {
            Poll::Ready(Some(Err(error))) => {
                tracing::error!(%error, "a response stream failed, closing the connection");
                if this.tasks.take().is_some() {
                    warn_skipped_tasks();
                }
            }
            Poll::Ready(Some(Ok(chunk))) => this.written += chunk.len() as u64,
            Poll::Ready(None) => this.ended = true,
            Poll::Pending => {}
        }
        polled.map(|chunk| chunk.map(|chunk| chunk.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        self.body.as_bytes().is_some_and(Bytes::is_empty)
    }

    fn size_hint(&self) -> SizeHint {
        match self.body.as_bytes() {
            Some(bytes) => SizeHint::with_exact(bytes.len() as u64),
            None => SizeHint::default(),
        }
    }
}

// skipped when the body fails, since the response was never sent whole, though not when the client goes away
pub(super) fn warn_skipped_tasks() {
    tracing::warn!("skipping the background tasks of a response whose stream failed");
}

impl Drop for ResponseBody {
    fn drop(&mut self) {
        // a whole body sent in one chunk is left empty, and hyper drops it without asking for the end
        if let Some(access) = self.access.take() {
            access.body_done(self.ended || self.is_end_stream(), self.written);
        }
        self.phase.response_finished();
        if let Some(tasks) = self.tasks.take() {
            // the receiver is gone only when the connection was closed at the shutdown timeout
            let _ = self
                .sent
                .send(Box::pin(tasks.run().instrument(self.span.clone())));
        }
    }
}
