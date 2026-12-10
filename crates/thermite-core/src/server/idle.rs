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
    // the client left while a request was read, so nothing more is written
    Gone,
}

impl Phase {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Head,
            1 => Self::Idle,
            2 => Self::Busy,
            3 => Self::Finishing,
            4 => Self::Upgraded,
            _ => Self::Gone,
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

    // so the answer to a request whose client has left is neither written nor logged
    pub(super) fn client_left(&self) {
        self.0.store(Phase::Gone as u8, Ordering::Relaxed);
    }

    pub(super) fn has_client_left(&self) -> bool {
        self.get() == Phase::Gone
    }
}

// how long a connection may wait for a request's head, for the next request after a response, and for the client to take what it is sent
#[derive(Debug, Clone, Copy)]
pub(super) struct StreamTimeouts {
    pub(super) header_read: Option<Duration>,
    pub(super) keep_alive: Option<Duration>,
    pub(super) write: Option<Duration>,
}

// a socket whose reads fail with TimedOut once the timeout of the connection's phase passes, and whose writes once the client has taken nothing for the write timeout, which makes hyper close it
pub(super) struct TimedStream<Stream> {
    stream: Stream,
    phase: ConnectionPhase,
    timeouts: StreamTimeouts,
    timer: Option<Pin<Box<Sleep>>>,
    armed_for: Option<Phase>,
    write_timer: Option<Pin<Box<Sleep>>>,
    write_armed: bool,
    linger: LingerLimits,
    lingering: Option<Lingering>,
}

impl<Stream> TimedStream<Stream> {
    pub(super) fn new(
        stream: Stream,
        phase: ConnectionPhase,
        timeouts: StreamTimeouts,
        linger: LingerLimits,
    ) -> Self {
        Self {
            stream,
            phase,
            timeouts,
            timer: None,
            armed_for: None,
            write_timer: None,
            write_armed: false,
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
            Phase::Busy | Phase::Finishing | Phase::Upgraded | Phase::Gone => None,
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

    // a write that goes through stops the timer, and one that has to wait starts it unless it runs already
    fn timed_write<Output>(
        &mut self,
        cx: &mut Context<'_>,
        write: impl FnOnce(Pin<&mut Stream>, &mut Context<'_>) -> Poll<io::Result<Output>>,
    ) -> Poll<io::Result<Output>>
    where
        Stream: Unpin,
    {
        let phase = self.phase.get();
        if phase == Phase::Gone {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let written = write(Pin::new(&mut self.stream), cx);
        let timeout = match (phase, self.timeouts.write) {
            (Phase::Upgraded, _) | (_, None) => None,
            (_, Some(timeout)) => Some(timeout),
        };
        let Some(timeout) = timeout.filter(|_| written.is_pending()) else {
            self.write_armed = false;
            return written;
        };
        if !self.write_armed {
            let deadline = Instant::now() + timeout;
            match &mut self.write_timer {
                Some(timer) => timer.as_mut().reset(deadline),
                None => self.write_timer = Some(Box::pin(sleep_until(deadline))),
            }
            self.write_armed = true;
        }
        let passed = self
            .write_timer
            .as_mut()
            .is_some_and(|timer| timer.as_mut().poll(cx).is_ready());
        if passed {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the client took nothing of the response within the write timeout",
            )))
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
        self.get_mut()
            .timed_write(cx, |stream, cx| stream.poll_write(cx, buffer))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.get_mut()
            .timed_write(cx, |stream, cx| stream.poll_write_vectored(cx, buffers))
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    // hyper flushes once its buffer is written, after the end of the body was queued
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let flushed = this.timed_write(cx, AsyncWrite::poll_flush);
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

    const NO_TIMEOUTS: StreamTimeouts = StreamTimeouts {
        header_read: None,
        keep_alive: None,
        write: None,
    };

    fn connection(
        linger: LingerLimits,
    ) -> (TimedStream<DuplexStream>, ConnectionPhase, DuplexStream) {
        let (server, client) = duplex(64 * 1024);
        let phase = ConnectionPhase::new();
        phase.request_started();
        let stream = TimedStream::new(server, phase.clone(), NO_TIMEOUTS, linger);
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

    const WRITE_TIMEOUT: Duration = Duration::from_millis(100);

    // a client whose connection holds 4 bytes, already taken
    async fn writing_to_a_full_connection(
        phase: ConnectionPhase,
        write: Option<Duration>,
    ) -> (TimedStream<DuplexStream>, DuplexStream) {
        let (server, client) = duplex(4);
        let timeouts = StreamTimeouts {
            write,
            ..NO_TIMEOUTS
        };
        let mut stream = TimedStream::new(server, phase, timeouts, limits(None, None));
        stream.write_all(b"1234").await.unwrap();
        (stream, client)
    }

    fn busy() -> ConnectionPhase {
        let phase = ConnectionPhase::new();
        phase.request_started();
        phase
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_the_client_takes_nothing_of_fails_at_the_write_timeout_and_not_before() {
        let (mut stream, _client) = writing_to_a_full_connection(busy(), Some(WRITE_TIMEOUT)).await;
        let mut writing = std::pin::pin!(stream.write_all(b"5"));

        let before = timeout(Duration::from_millis(99), &mut writing).await;
        let at = timeout(Duration::from_millis(1), &mut writing).await;

        assert!(before.is_err());
        assert_eq!(at.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn the_write_timeout_starts_again_once_the_client_takes_some() {
        let (mut stream, mut client) =
            writing_to_a_full_connection(busy(), Some(WRITE_TIMEOUT)).await;
        let mut writing = std::pin::pin!(stream.write_all(b"5678"));

        assert!(
            timeout(Duration::from_millis(60), &mut writing)
                .await
                .is_err()
        );
        let mut taken = [0; 2];
        client.read_exact(&mut taken).await.unwrap();
        let after_progress = timeout(Duration::from_millis(99), &mut writing).await;
        let past = timeout(Duration::from_millis(1), &mut writing).await;

        assert!(after_progress.is_err());
        assert_eq!(past.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_waits_without_limit_when_the_write_timeout_is_off_or_on_a_websocket() {
        let upgraded = busy();
        upgraded.0.store(Phase::Upgraded as u8, Ordering::Relaxed);
        for (phase, write) in [(busy(), None), (upgraded, Some(WRITE_TIMEOUT))] {
            let (mut stream, _client) = writing_to_a_full_connection(phase, write).await;

            let waited = timeout(Duration::from_secs(60), stream.write_all(b"5")).await;

            assert!(waited.is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn writes_nothing_once_the_client_has_left() {
        let phase = busy();
        let (mut stream, _client) =
            writing_to_a_full_connection(phase.clone(), Some(WRITE_TIMEOUT)).await;

        phase.client_left();
        let written = stream.write(b"5").await;
        let flushed = stream.flush().await;

        assert!(phase.has_client_left());
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(flushed.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test(start_paused = true)]
    async fn an_upgraded_connection_closes_without_lingering() {
        let (mut stream, phase, _client) = connection(limits(None, None));
        phase.0.store(Phase::Upgraded as u8, Ordering::Relaxed);

        let shutdown = timeout(Duration::from_secs(60), stream.shutdown()).await;

        assert!(shutdown.unwrap().is_ok());
    }
}
