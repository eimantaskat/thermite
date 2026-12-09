use std::future::Future;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep_until};

use super::linger::{LingerLimits, Lingering};

// what a connection is waiting for, which picks the timeout that applies
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    // a request's head, from the connection opening or the head's first byte
    Head,
    // the next request on a keep-alive connection
    Idle,
    // the app, a request body or a response being written
    Busy,
    // the response's body is done but some of it may still wait in hyper's buffer for the client
    Finishing,
    // a WebSocket, which has timeouts of its own
    Upgraded,
}

impl Phase {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Head,
            1 => Self::Idle,
            2 => Self::Busy,
            3 => Self::Finishing,
            _ => Self::Upgraded,
        }
    }
}

// the phase of one connection, moved by its requests and responses and read by its TimedStream
#[derive(Debug, Clone)]
pub(super) struct ConnectionPhase(Arc<AtomicU8>);

// a single atomic orders its own changes, so no other memory needs to follow them
impl ConnectionPhase {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(Phase::Head as u8)))
    }

    fn get(&self) -> Phase {
        Phase::from_u8(self.0.load(Ordering::Relaxed))
    }

    fn change(&self, from: Phase, to: Phase) -> bool {
        self.0
            .compare_exchange(from as u8, to as u8, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }

    pub(super) fn request_started(&self) {
        self.0.store(Phase::Busy as u8, Ordering::Relaxed);
    }

    // hyper drops the body once its end is queued, so the connection is idle only after the next flush; an upgraded one stays upgraded
    pub(super) fn response_finished(&self) {
        self.change(Phase::Busy, Phase::Finishing);
    }

    #[cfg(feature = "websocket")]
    pub(super) fn upgraded(&self) {
        self.0.store(Phase::Upgraded as u8, Ordering::Relaxed);
    }
}

// how long a connection may wait for a request's head, and for the next request after a response
#[derive(Debug, Clone, Copy)]
pub(super) struct IdleTimeouts {
    pub(super) header_read: Option<Duration>,
    pub(super) keep_alive: Option<Duration>,
}

// a socket whose reads fail with TimedOut once the timeout of the connection's phase passes, which makes hyper close it
pub(super) struct TimedStream<Stream> {
    stream: Stream,
    phase: ConnectionPhase,
    timeouts: IdleTimeouts,
    timer: Option<Pin<Box<Sleep>>>,
    armed_for: Option<Phase>,
    linger: LingerLimits,
    lingering: Option<Lingering>,
}

impl<Stream> TimedStream<Stream> {
    pub(super) fn new(
        stream: Stream,
        phase: ConnectionPhase,
        timeouts: IdleTimeouts,
        linger: LingerLimits,
    ) -> Self {
        Self {
            stream,
            phase,
            timeouts,
            timer: None,
            armed_for: None,
            linger,
            lingering: None,
        }
    }

    // armed on the first read that has to wait, so a request arriving whole sets no timer
    fn poll_timeout(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let phase = self.phase.get();
        let timeout = match phase {
            Phase::Head => self.timeouts.header_read,
            Phase::Idle => self.timeouts.keep_alive,
            Phase::Busy | Phase::Finishing | Phase::Upgraded => None,
        };
        let Some(timeout) = timeout else {
            self.armed_for = None;
            return Poll::Pending;
        };
        if self.armed_for != Some(phase) {
            let deadline = Instant::now() + timeout;
            match &mut self.timer {
                Some(timer) => timer.as_mut().reset(deadline),
                None => self.timer = Some(Box::pin(sleep_until(deadline))),
            }
            self.armed_for = Some(phase);
        }
        let passed = self
            .timer
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready());
        if passed {
            Poll::Ready(Err(timed_out(phase)))
        } else {
            Poll::Pending
        }
    }
}

fn timed_out(phase: Phase) -> io::Error {
    let message = if phase == Phase::Idle {
        "no request came within the keep-alive timeout"
    } else {
        "the request's head did not arrive within the header read timeout"
    };
    io::Error::new(io::ErrorKind::TimedOut, message)
}

impl<Stream: AsyncRead + Unpin> AsyncRead for TimedStream<Stream> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let filled = buffer.filled().len();
        match Pin::new(&mut this.stream).poll_read(cx, buffer) {
            Poll::Ready(read) => {
                // the timer of an earlier head would otherwise be taken for this one's
                if buffer.filled().len() > filled && this.phase.change(Phase::Idle, Phase::Head) {
                    this.armed_for = None;
                }
                Poll::Ready(read)
            }
            Poll::Pending => this.poll_timeout(cx),
        }
    }
}

impl<Stream: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TimedStream<Stream> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buffer)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, buffers)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    // hyper flushes once its buffer is written, after the end of the body was queued
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let flushed = Pin::new(&mut this.stream).poll_flush(cx);
        if matches!(flushed, Poll::Ready(Ok(())))
            && this.phase.change(Phase::Finishing, Phase::Idle)
        {
            this.armed_for = None;
            // a read left waiting while the response was written is polled again, so it sets the keep-alive timer
            cx.waker().wake_by_ref();
        }
        flushed
    }

    // hyper shuts down a connection it closes cleanly, and a WebSocket closes with a handshake of its own
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.phase.get() == Phase::Upgraded {
            return Pin::new(&mut this.stream).poll_shutdown(cx);
        }
        if this.lingering.is_none() {
            ready!(Pin::new(&mut this.stream).poll_shutdown(cx))?;
        }
        let lingering = this
            .lingering
            .get_or_insert_with(|| Lingering::new(this.linger));
        ready!(lingering.poll_discard(&mut this.stream, cx));
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
    use tokio::time::timeout;

    use super::*;

    const NO_IDLE_TIMEOUTS: IdleTimeouts = IdleTimeouts {
        header_read: None,
        keep_alive: None,
    };

    fn connection(
        linger: LingerLimits,
    ) -> (TimedStream<DuplexStream>, ConnectionPhase, DuplexStream) {
        let (server, client) = duplex(64 * 1024);
        let phase = ConnectionPhase::new();
        phase.request_started();
        let stream = TimedStream::new(server, phase.clone(), NO_IDLE_TIMEOUTS, linger);
        (stream, phase, client)
    }

    fn limits(timeout: Option<Duration>, bytes: Option<usize>) -> LingerLimits {
        LingerLimits { timeout, bytes }
    }

    #[tokio::test(start_paused = true)]
    async fn shuts_down_its_side_and_lingers_until_the_client_closes() {
        let (mut stream, _phase, mut client) = connection(limits(None, None));
        let mut shutdown = std::pin::pin!(stream.shutdown());

        assert!(
            timeout(Duration::from_secs(60), &mut shutdown)
                .await
                .is_err()
        );
        let mut end = [0; 1];
        assert_eq!(client.read(&mut end).await.unwrap(), 0);
        client.write_all(&vec![b'x'; 60_000]).await.unwrap();
        assert!(
            timeout(Duration::from_secs(60), &mut shutdown)
                .await
                .is_err()
        );
        drop(client);
        assert!(shutdown.await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn lingers_until_the_linger_timeout_and_no_longer() {
        let linger = Duration::from_millis(100);
        let (mut stream, _phase, _client) = connection(limits(Some(linger), None));
        let mut shutdown = std::pin::pin!(stream.shutdown());

        let before = timeout(Duration::from_millis(99), &mut shutdown).await;
        let at = timeout(Duration::from_millis(1), &mut shutdown).await;

        assert!(before.is_err());
        assert!(at.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn lingers_through_the_linger_limit_and_stops_one_byte_past_it() {
        let (mut stream, _phase, mut client) = connection(limits(None, Some(10_000)));
        let mut shutdown = std::pin::pin!(stream.shutdown());

        client.write_all(&[b'x'; 10_000]).await.unwrap();
        let at_the_limit = timeout(Duration::from_secs(60), &mut shutdown).await;
        client.write_all(b"x").await.unwrap();
        let past_it = timeout(Duration::from_secs(60), &mut shutdown).await;

        assert!(at_the_limit.is_err());
        assert!(past_it.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn takes_the_largest_linger_limit() {
        let (mut stream, _phase, mut client) = connection(limits(None, Some(usize::MAX)));
        let mut shutdown = std::pin::pin!(stream.shutdown());

        client.write_all(&vec![b'x'; 60_000]).await.unwrap();

        assert!(
            timeout(Duration::from_secs(60), &mut shutdown)
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_shutdown_past_the_linger_limit_is_ready_at_once() {
        let (mut stream, _phase, mut client) = connection(limits(None, Some(4)));
        client.write_all(b"12345").await.unwrap();

        let first = timeout(Duration::from_secs(60), stream.shutdown()).await;
        client.write_all(b"6789").await.unwrap();
        let second = timeout(Duration::from_secs(60), stream.shutdown()).await;

        assert!(first.unwrap().is_ok());
        assert!(second.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn an_upgraded_connection_closes_without_lingering() {
        let (mut stream, phase, _client) = connection(limits(None, None));
        phase.0.store(Phase::Upgraded as u8, Ordering::Relaxed);

        let shutdown = timeout(Duration::from_secs(60), stream.shutdown()).await;

        assert!(shutdown.unwrap().is_ok());
    }
}
