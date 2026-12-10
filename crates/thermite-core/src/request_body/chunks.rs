use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt};
use http::Extensions;
use tokio::sync::oneshot;
use tokio::time::{Instant, Sleep};

use super::{BodyEnd, BodyRefusal};
use crate::handler::Request;

type Chunks = Pin<Box<dyn Stream<Item = Result<Bytes, BodyRefusal>> + Send>>;

// a request body as it arrives
pub(crate) struct BodyChunks(Chunks);

impl BodyChunks {
    pub(crate) fn new(
        chunks: impl Stream<Item = Result<Bytes, BodyRefusal>> + Send + 'static,
    ) -> Self {
        Self(Box::pin(chunks))
    }

    // a body already read, handed out in pieces of at most `size` bytes
    pub(crate) fn from_bytes(body: Bytes, size: usize) -> Self {
        let size = size.max(1);
        let pieces = (0..body.len())
            .step_by(size)
            .map(move |start| Ok(body.slice(start..body.len().min(start + size))));
        Self::new(stream::iter(pieces))
    }

    // refused once past `limit` bytes or `deadline`, with the end told to the `BodyEnd`, which also ends at the deadline whether or not the body is being read
    pub(crate) fn limited(self, limit: usize, deadline: Option<Instant>) -> (Self, BodyEnd) {
        let (end, receiver) = oneshot::channel();
        let limited = Limited {
            chunks: self,
            remaining: limit,
            deadline: deadline.map(|deadline| Box::pin(tokio::time::sleep_until(deadline))),
            end: Some(end),
        };
        (Self::new(limited), BodyEnd::new(receiver, deadline))
    }
}

impl BodyChunks {
    // the rest of the body in one piece
    pub(crate) async fn into_bytes(mut self) -> Result<Bytes, BodyRefusal> {
        let mut body = bytes::BytesMut::new();
        while let Some(chunk) = self.next().await {
            body.extend_from_slice(&chunk?);
        }
        Ok(body.freeze())
    }
}

impl Stream for BodyChunks {
    type Item = Result<Bytes, BodyRefusal>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_next_unpin(cx)
    }
}

struct Limited {
    chunks: BodyChunks,
    remaining: usize,
    deadline: Option<Pin<Box<Sleep>>>,
    // dropped at the end, or with the stream, which tells the receiver either way
    end: Option<oneshot::Sender<()>>,
}

impl Stream for Limited {
    type Item = Result<Bytes, BodyRefusal>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.end.is_none() {
            return Poll::Ready(None);
        }
        let last = match self.chunks.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(chunk))) => match self.remaining.checked_sub(chunk.len()) {
                Some(remaining) => {
                    self.remaining = remaining;
                    return Poll::Ready(Some(Ok(chunk)));
                }
                None => Some(Err(BodyRefusal::TooLarge)),
            },
            Poll::Ready(Some(Err(refusal))) => Some(Err(refusal)),
            Poll::Ready(None) => None,
            Poll::Pending => {
                let timed_out = self
                    .deadline
                    .as_mut()
                    .is_some_and(|deadline| deadline.as_mut().poll(cx).is_ready());
                if !timed_out {
                    return Poll::Pending;
                }
                Some(Err(BodyRefusal::TimedOut))
            }
        };
        self.end = None;
        Poll::Ready(last)
    }
}

// the body of a request the router reads as it arrives, which only the router can name and take
#[derive(Clone)]
pub(crate) struct UnreadBody(Arc<Mutex<Option<BodyChunks>>>);

impl UnreadBody {
    pub(crate) fn add_to(chunks: BodyChunks, extensions: &mut Extensions) {
        extensions.insert(Self(Arc::new(Mutex::new(Some(chunks)))));
    }

    pub(crate) fn take_from(request: &Request) -> Option<BodyChunks> {
        request.extensions().get::<Self>().and_then(|unread| {
            unread
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::poll_fn;
    use std::time::Duration;

    use futures_util::stream::TryStreamExt;

    use super::*;

    async fn collect(chunks: BodyChunks) -> Result<Vec<Bytes>, BodyRefusal> {
        chunks.try_collect().await
    }

    #[tokio::test]
    async fn hands_out_a_body_read_whole_in_pieces() {
        let pieces = collect(BodyChunks::from_bytes(Bytes::from_static(b"abcde"), 2)).await;

        assert_eq!(pieces.unwrap(), ["ab", "cd", "e"]);
        assert_eq!(
            collect(BodyChunks::from_bytes(Bytes::new(), 2)).await,
            Ok(Vec::new())
        );
        assert_eq!(
            collect(BodyChunks::from_bytes(Bytes::from_static(b"ab"), 0))
                .await
                .unwrap(),
            ["a", "b"]
        );
    }

    #[tokio::test]
    async fn refuses_a_body_one_byte_past_its_limit_and_ends_there() {
        let body = || BodyChunks::from_bytes(Bytes::from_static(b"abcde"), 2);

        let (at_limit, end) = body().limited(5, None);
        assert_eq!(collect(at_limit).await.unwrap().concat(), b"abcde");
        end.wait().await;

        let (past_limit, end) = body().limited(4, None);
        assert_eq!(collect(past_limit).await, Err(BodyRefusal::TooLarge));
        end.wait().await;

        let (mut refused, _) = body().limited(1, None);
        assert_eq!(refused.next().await, Some(Err(BodyRefusal::TooLarge)));
        assert_eq!(refused.next().await, None);
    }

    #[tokio::test]
    async fn passes_on_a_refusal_from_the_body() {
        let failing = BodyChunks::new(stream::iter([
            Ok(Bytes::from_static(b"a")),
            Err(BodyRefusal::Unreadable),
        ]));

        let (chunks, end) = failing.limited(10, None);

        assert_eq!(collect(chunks).await, Err(BodyRefusal::Unreadable));
        end.wait().await;
    }

    fn in_30_seconds() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_a_body_that_stops_arriving() {
        let stalled = BodyChunks::new(stream::pending());
        let (mut chunks, end) = stalled.limited(10, Some(in_30_seconds()));

        assert_eq!(chunks.next().await, Some(Err(BodyRefusal::TimedOut)));
        end.wait().await;
    }

    #[tokio::test(start_paused = true)]
    async fn ends_at_the_deadline_while_nothing_reads_the_body() {
        let started = Instant::now();
        let (chunks, end) = BodyChunks::new(stream::pending()).limited(10, Some(in_30_seconds()));

        end.wait().await;

        assert_eq!(started.elapsed(), Duration::from_secs(30));
        drop(chunks);
    }

    #[tokio::test]
    async fn tells_the_end_when_the_body_is_dropped_unread() {
        let (chunks, end) = BodyChunks::new(stream::pending()).limited(10, None);
        let mut waiting = Box::pin(end.wait());
        assert!(
            poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
                .await
                .is_pending()
        );

        drop(chunks);

        waiting.await;
    }

    #[tokio::test]
    async fn gives_the_unread_body_out_once() {
        let mut request = Request::new(Bytes::new());
        assert!(UnreadBody::take_from(&request).is_none());
        UnreadBody::add_to(
            BodyChunks::from_bytes(Bytes::from_static(b"a"), 1),
            request.extensions_mut(),
        );

        let chunks = UnreadBody::take_from(&request).unwrap();

        assert_eq!(collect(chunks).await.unwrap(), ["a"]);
        assert!(UnreadBody::take_from(&request).is_none());
    }
}
