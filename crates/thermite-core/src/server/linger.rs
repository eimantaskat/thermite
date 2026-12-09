use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Instant, Sleep, sleep_until};

const DISCARD_SIZE: usize = 8 * 1024;
// so a client sending fast without a byte limit can't hold the connection's task
const READS_PER_POLL: usize = 16;

// how long and how much a connection reads and discards once its side is shut down
#[derive(Debug, Clone, Copy)]
pub(super) struct LingerLimits {
    pub(super) timeout: Option<Duration>,
    pub(super) bytes: Option<usize>,
}

// a closing connection reading what the client still sends, so closing with it unread doesn't reset the connection before the client reads the answer
pub(super) struct Lingering {
    deadline: Option<Pin<Box<Sleep>>>,
    limit: Option<usize>,
    discarded: usize,
    done: bool,
}

impl Lingering {
    pub(super) fn new(limits: LingerLimits) -> Self {
        Self {
            deadline: limits
                .timeout
                .map(|timeout| Box::pin(sleep_until(Instant::now() + timeout))),
            limit: limits.bytes,
            discarded: 0,
            done: false,
        }
    }

    // ready once the client has closed, a read failed, more than the limit came or the time passed, and ready from then on without reading
    pub(super) fn poll_discard<Stream: AsyncRead + Unpin>(
        &mut self,
        stream: &mut Stream,
        cx: &mut Context<'_>,
    ) -> Poll<()> {
        if !self.done && self.poll_reads(stream, cx).is_ready() {
            self.done = true;
        }
        if self.done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    fn poll_reads<Stream: AsyncRead + Unpin>(
        &mut self,
        stream: &mut Stream,
        cx: &mut Context<'_>,
    ) -> Poll<()> {
        let mut discard = [0; DISCARD_SIZE];
        for _ in 0..READS_PER_POLL {
            if self.passed(cx) {
                return Poll::Ready(());
            }
            // one byte past the limit is enough to know it was passed
            let room = self.limit.map_or(DISCARD_SIZE, |limit| {
                limit
                    .saturating_sub(self.discarded)
                    .saturating_add(1)
                    .min(DISCARD_SIZE)
            });
            let mut buffer = ReadBuf::new(&mut discard[..room]);
            match Pin::new(&mut *stream).poll_read(cx, &mut buffer) {
                Poll::Ready(Ok(())) if buffer.filled().is_empty() => return Poll::Ready(()),
                Poll::Ready(Ok(())) => {
                    self.discarded = self.discarded.saturating_add(buffer.filled().len());
                    if self.limit.is_some_and(|limit| self.discarded > limit) {
                        return Poll::Ready(());
                    }
                }
                Poll::Ready(Err(_)) => return Poll::Ready(()),
                Poll::Pending => return Poll::Pending,
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn passed(&mut self, cx: &mut Context<'_>) -> bool {
        self.deadline
            .as_mut()
            .is_some_and(|deadline| deadline.as_mut().poll(cx).is_ready())
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use tokio::io::repeat;

    use super::*;

    struct Failing;

    impl AsyncRead for Failing {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buffer: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
        }
    }

    async fn poll_once(
        lingering: &mut Lingering,
        stream: &mut (impl AsyncRead + Unpin),
    ) -> Poll<()> {
        poll_fn(|cx| Poll::Ready(lingering.poll_discard(stream, cx))).await
    }

    #[tokio::test]
    async fn stops_at_a_failed_read() {
        let mut lingering = Lingering::new(LingerLimits {
            timeout: None,
            bytes: None,
        });

        assert!(poll_once(&mut lingering, &mut Failing).await.is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_sending_without_pause_is_read_a_share_at_a_time_until_the_timeout() {
        let timeout = Duration::from_millis(100);
        let mut lingering = Lingering::new(LingerLimits {
            timeout: Some(timeout),
            bytes: None,
        });
        let mut sending = repeat(b'x');

        let first = poll_once(&mut lingering, &mut sending).await;
        tokio::time::advance(timeout).await;
        let after = poll_once(&mut lingering, &mut sending).await;

        assert!(first.is_pending());
        assert_eq!(lingering.discarded, READS_PER_POLL * DISCARD_SIZE);
        assert!(after.is_ready());
    }

    #[tokio::test]
    async fn once_done_it_stays_done_without_reading_again() {
        let mut lingering = Lingering::new(LingerLimits {
            timeout: None,
            bytes: Some(5),
        });
        let mut sending = repeat(b'x');

        let first = poll_once(&mut lingering, &mut sending).await;
        let again = poll_once(&mut lingering, &mut sending).await;

        assert!(first.is_ready());
        assert!(again.is_ready());
        assert_eq!(lingering.discarded, 6);
    }

    #[tokio::test]
    async fn reads_one_byte_past_the_limit_and_no_more() {
        let mut lingering = Lingering::new(LingerLimits {
            timeout: None,
            bytes: Some(5),
        });

        let polled = poll_once(&mut lingering, &mut repeat(b'x')).await;

        assert!(polled.is_ready());
        assert_eq!(lingering.discarded, 6);
    }
}
