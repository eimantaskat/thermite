use std::future::{Future, pending};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::mpsc::{self, OwnedPermit};
use tokio::sync::{oneshot, watch};
use tokio::time::{Instant, timeout_at};

use super::exception::WebSocketException;
use super::limits::WebSocketLimits;
use super::socket::{Event, Socket};
use super::{CloseCode, Message, WebSocketDisconnect};
use crate::shutdown::Shutdown;

// what the handler asks of the server's end
pub(crate) enum Command {
    Send(Message, oneshot::Sender<Result<(), WebSocketDisconnect>>),
    Close(CloseCode, String, oneshot::Sender<WebSocketDisconnect>),
}

// the handler's end: messages come through a channel, which unlike a reply keeps one a dropped call didn't take
pub(crate) struct Handle {
    pub(crate) commands: mpsc::Sender<Command>,
    pub(crate) messages: mpsc::Receiver<Message>,
    pub(crate) closed: Arc<OnceLock<WebSocketDisconnect>>,
    // turns true once the connection has closed
    pub(crate) closing: watch::Receiver<bool>,
    // set by a receiver dropped with a message it had not taken
    pub(crate) dropped_unread: Arc<AtomicBool>,
}

// the server's end of an accepted WebSocket, which reads, pings and times the client whatever the handler is doing
pub(crate) struct Driver {
    socket: Socket,
    shutdown: Shutdown,
    clock: Clock,
    commands: mpsc::Receiver<Command>,
    // dropped once the connection has closed, which ends the handler's messages
    messages: Option<mpsc::Sender<Message>>,
    // room for the next message, taken only once the handler has the last one, so at most one is read ahead
    room: Option<OwnedPermit<Message>>,
    // the handler dropped its receiving end, so the client is read with nowhere to put a message
    unreceived: bool,
    closing: watch::Sender<bool>,
    dropped_unread: Arc<AtomicBool>,
}

impl Driver {
    pub(crate) fn new(
        socket: Socket,
        shutdown: Shutdown,
        limits: &WebSocketLimits,
    ) -> (Self, Handle) {
        let (commands, received) = mpsc::channel(1);
        let (messages, receiving) = mpsc::channel(1);
        let closed = socket.closed_handle();
        let (closing, watching) = watch::channel(false);
        let dropped_unread = Arc::new(AtomicBool::new(false));
        let driver = Self {
            socket,
            shutdown,
            clock: Clock::new(limits),
            commands: received,
            messages: Some(messages),
            room: None,
            unreceived: false,
            closing,
            dropped_unread: Arc::clone(&dropped_unread),
        };
        let handle = Handle {
            commands,
            messages: receiving,
            closed,
            closing: watching,
            dropped_unread,
        };
        (driver, handle)
    }

    // runs until the handler has finished and either let go of its connection or the connection has closed, then closes
    // with 1000; a handler that ends with an exception or a panic closes at once, whatever halves are still held
    pub(crate) async fn run(
        mut self,
        handler: impl Future<Output = Result<(), WebSocketException>>,
    ) {
        let mut handler = pin!(handler);
        let mut finished = None;
        let mut released = false;
        let ended = loop {
            let closed = self.socket.is_closed();
            if let Some(ended) = finished.take_if(|_| released || closed) {
                break ended;
            }
            let open = !self.socket.is_closed();
            let reading = open && (self.room.is_some() || self.unreceived);
            let due = if reading {
                self.clock.next()
            } else {
                self.clock.unread_due()
            };
            tokio::select! {
                ended = &mut handler, if finished.is_none() => {
                    // a receiver the handler dropped as it returned left nothing behind that anyone was to take
                    self.dropped_unread.store(false, Ordering::Relaxed);
                    if let Err(exception) = &ended {
                        self.socket.close(exception.code(), exception.reason()).await;
                    }
                    finished = Some(ended);
                }
                command = self.commands.recv(), if !released => match command {
                    Some(command) => self.answer(command).await,
                    None => released = true,
                },
                room = reserve(self.messages.as_ref()), if open && self.room.is_none() => {
                    if let Some(room) = room {
                        self.room = Some(room);
                        // the handler has every message read so far, so the client is timed again
                        self.clock.restart(Instant::now());
                    } else {
                        self.messages = None;
                        self.unreceived = true;
                        if self.dropped_unread.load(Ordering::Relaxed) {
                            self.stopped_receiving().await;
                        }
                    }
                }
                event = self.socket.next(), if reading => self.read(event).await,
                due = sleep_until(due), if open => self.on_due(due).await,
                () = self.shutdown.requested(), if open => {
                    // like uvicorn, which closes every WebSocket when it shuts down, whatever its handler is doing
                    self.socket.close(CloseCode::SERVICE_RESTART, "").await;
                }
            }
            if self.socket.is_closed() {
                self.room = None;
                self.messages = None;
                self.closing.send_replace(true);
            }
        };
        let (code, reason) = match &ended {
            Ok(()) => (CloseCode::NORMAL, ""),
            Err(exception) => (exception.code(), exception.reason()),
        };
        self.socket.close(code, reason).await;
        self.closing.send_replace(true);
    }

    async fn answer(&mut self, command: Command) {
        match command {
            Command::Send(message, reply) => {
                let sent = self.write(Write::Message(message)).await;
                let _ = reply.send(sent);
            }
            Command::Close(code, reason, reply) => {
                let _ = reply.send(self.socket.close(code, &reason).await);
            }
        }
    }

    async fn read(&mut self, event: Event) {
        match event {
            Event::Message(message) => match self.room.take() {
                Some(room)
                    if self
                        .messages
                        .as_ref()
                        .is_some_and(|messages| !messages.is_closed()) =>
                {
                    room.send(message);
                    self.clock.waiting(Instant::now());
                }
                _ => self.stopped_receiving().await,
            },
            Event::Pong => self.clock.answered(),
            Event::Other | Event::Closed => {}
        }
    }

    async fn stopped_receiving(&mut self) {
        tracing::debug!("closing a WebSocket whose handler stopped receiving");
        self.socket.close(CloseCode::INTERNAL_ERROR, "").await;
    }

    async fn on_due(&mut self, due: Due) {
        match due {
            Due::Gone => {
                tracing::debug!("dropping a WebSocket whose client did not answer a ping");
                self.socket.close(CloseCode::ABNORMAL, "").await;
            }
            Due::Quiet => {
                self.socket.close(CloseCode::GOING_AWAY, "").await;
            }
            Due::Unread => {
                tracing::debug!("closing a WebSocket whose handler did not take a message");
                self.socket.close(CloseCode::INTERNAL_ERROR, "").await;
            }
            Due::Ping => {
                self.clock.pinged(Instant::now());
                let _ = self.write(Write::Ping).await;
            }
        }
    }

    // a client that doesn't take what is written within the ping timeout is taken to be gone, as one that doesn't answer a ping is
    async fn write(&mut self, write: Write) -> Result<(), WebSocketDisconnect> {
        let started = Instant::now();
        let socket = &mut self.socket;
        let writing = async move {
            match write {
                Write::Message(message) => socket.send(message).await,
                Write::Ping => socket.ping().await,
            }
        };
        let written = match self.clock.write_deadline(started) {
            Some(deadline) => timeout_at(deadline, writing).await.ok(),
            None => Some(writing.await),
        };
        // nothing the client sent is read meanwhile, so an answer or a message waiting unread counts as on time
        self.clock.unread_for(started.elapsed());
        if let Some(written) = written {
            return written;
        }
        tracing::debug!("dropping a WebSocket whose client stopped reading");
        Err(self.socket.close(CloseCode::ABNORMAL, "").await)
    }
}

enum Write {
    Message(Message),
    Ping,
}

async fn reserve(messages: Option<&mpsc::Sender<Message>>) -> Option<OwnedPermit<Message>> {
    match messages {
        Some(messages) => messages.clone().reserve_owned().await.ok(),
        None => pending().await,
    }
}

async fn sleep_until(due: Option<(Instant, Due)>) -> Due {
    match due {
        Some((deadline, due)) => {
            tokio::time::sleep_until(deadline).await;
            due
        }
        None => pending().await,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    Ping,
    // no answer to a ping in time
    Gone,
    // no message in time
    Quiet,
    // the handler left a message untaken
    Unread,
}

// when the client is next pinged, has to answer by and has to send a message by, and when the handler has to take one
#[derive(Debug)]
struct Clock {
    ping_interval: Option<Duration>,
    ping_timeout: Option<Duration>,
    idle_timeout: Option<Duration>,
    unread_timeout: Option<Duration>,
    next_ping: Option<Instant>,
    answer_by: Option<Instant>,
    quiet_until: Option<Instant>,
    taken_by: Option<Instant>,
}

impl Clock {
    fn new(limits: &WebSocketLimits) -> Self {
        let mut clock = Self {
            ping_interval: limits.ping_interval(),
            ping_timeout: limits.ping_timeout(),
            idle_timeout: limits.idle_timeout(),
            unread_timeout: limits.unread_timeout(),
            next_ping: None,
            answer_by: None,
            quiet_until: None,
            taken_by: None,
        };
        clock.restart(Instant::now());
        clock
    }

    // the client was just heard from
    fn restart(&mut self, now: Instant) {
        self.next_ping = self.ping_interval.map(|interval| now + interval);
        self.answer_by = None;
        self.quiet_until = self.idle_timeout.map(|timeout| now + timeout);
        self.taken_by = None;
    }

    // a message read from the client now waits for the handler
    fn waiting(&mut self, now: Instant) {
        self.taken_by = self.unread_timeout.map(|timeout| now + timeout);
    }

    // the one thing timed while a message waits for the handler
    fn unread_due(&self) -> Option<(Instant, Due)> {
        Some((self.taken_by?, Due::Unread))
    }

    fn pinged(&mut self, now: Instant) {
        self.next_ping = self.ping_interval.map(|interval| now + interval);
        self.answer_by = self.ping_timeout.map(|timeout| now + timeout);
    }

    fn answered(&mut self) {
        self.answer_by = None;
    }

    // the client was not read for `elapsed`, which is not held against it
    fn unread_for(&mut self, elapsed: Duration) {
        for deadline in [&mut self.answer_by, &mut self.quiet_until]
            .into_iter()
            .flatten()
        {
            *deadline += elapsed;
        }
    }

    // one ping waits for its answer before the next is sent
    fn ping_at(&self) -> Option<Instant> {
        match self.answer_by {
            Some(_) => None,
            None => self.next_ping,
        }
    }

    // the first thing due and when; of two due at once, a missed answer comes first, then the quiet client
    fn next(&self) -> Option<(Instant, Due)> {
        [
            (self.answer_by, Due::Gone),
            (self.quiet_until, Due::Quiet),
            (self.ping_at(), Due::Ping),
        ]
        .into_iter()
        .filter_map(|(deadline, due)| Some((deadline?, due)))
        .min_by_key(|(deadline, _)| *deadline)
    }

    fn write_deadline(&self, now: Instant) -> Option<Instant> {
        self.ping_timeout.map(|timeout| now + timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn clock(ping_interval: u64, ping_timeout: u64, idle_timeout: u64) -> (Clock, Instant) {
        let limits = WebSocketLimits::default()
            .with_ping_interval(Duration::from_secs(ping_interval))
            .with_ping_timeout(Duration::from_secs(ping_timeout))
            .with_idle_timeout(Duration::from_secs(idle_timeout));
        let mut clock = Clock::new(&limits);
        let start = Instant::now();
        clock.restart(start);
        (clock, start)
    }

    #[test]
    fn pings_after_the_interval_and_waits_for_the_answer_before_the_next() {
        let (mut clock, start) = clock(20, 20, 300);

        assert_eq!(clock.next(), Some((start + SECOND * 20, Due::Ping)));

        clock.pinged(start + SECOND * 20);
        assert_eq!(clock.next(), Some((start + SECOND * 40, Due::Gone)));

        clock.answered();
        assert_eq!(clock.next(), Some((start + SECOND * 40, Due::Ping)));
    }

    #[test]
    fn a_quiet_client_is_due_at_the_idle_timeout_and_a_message_restarts_it() {
        let (mut clock, start) = clock(20, 20, 30);
        clock.pinged(start + SECOND * 20);
        clock.answered();

        assert_eq!(clock.next(), Some((start + SECOND * 30, Due::Quiet)));

        clock.restart(start + SECOND * 25);
        assert_eq!(clock.next(), Some((start + SECOND * 45, Due::Ping)));
    }

    #[test]
    fn without_a_ping_timeout_pings_go_on_unanswered() {
        let limits = WebSocketLimits::default()
            .with_ping_interval(SECOND)
            .with_ping_timeout(None)
            .with_idle_timeout(None);
        let mut clock = Clock::new(&limits);
        let start = Instant::now();
        clock.restart(start);

        clock.pinged(start + SECOND);

        assert_eq!(clock.next(), Some((start + SECOND * 2, Due::Ping)));
        assert_eq!(clock.write_deadline(start), None);
    }

    #[test]
    fn with_every_timer_off_nothing_is_ever_due() {
        let limits = WebSocketLimits::default()
            .with_ping_interval(None)
            .with_ping_timeout(None)
            .with_idle_timeout(None);
        let clock = Clock::new(&limits);

        assert_eq!(clock.next(), None);
    }

    #[test]
    fn time_the_client_is_not_read_moves_its_answer_and_idle_deadlines_but_not_the_next_ping() {
        let (mut clock, start) = clock(20, 20, 30);
        clock.pinged(start + SECOND * 20);

        clock.unread_for(SECOND * 15);

        assert_eq!(clock.next(), Some((start + SECOND * 45, Due::Quiet)));
        clock.answered();
        assert_eq!(clock.next(), Some((start + SECOND * 40, Due::Ping)));
    }

    #[test]
    fn a_waiting_message_is_due_at_the_unread_timeout_until_the_handler_takes_it() {
        let limits = WebSocketLimits::default().with_unread_timeout(SECOND * 7);
        let mut clock = Clock::new(&limits);
        let start = Instant::now();
        assert_eq!(clock.unread_due(), None);

        clock.waiting(start);
        assert_eq!(clock.unread_due(), Some((start + SECOND * 7, Due::Unread)));

        clock.restart(start + SECOND);
        assert_eq!(clock.unread_due(), None);
    }

    #[test]
    fn without_an_unread_timeout_a_waiting_message_is_never_due() {
        let limits = WebSocketLimits::default().with_unread_timeout(None);
        let mut clock = Clock::new(&limits);

        clock.waiting(Instant::now());

        assert_eq!(clock.unread_due(), None);
    }

    #[test]
    fn time_not_read_leaves_timers_that_are_off_off() {
        let limits = WebSocketLimits::default()
            .with_ping_interval(None)
            .with_ping_timeout(None)
            .with_idle_timeout(None);
        let mut clock = Clock::new(&limits);

        clock.unread_for(SECOND);

        assert_eq!(clock.next(), None);
    }

    #[test]
    fn a_missed_answer_comes_before_a_quiet_client_due_at_the_same_time() {
        let (mut clock, start) = clock(20, 10, 30);

        clock.pinged(start + SECOND * 20);

        assert_eq!(clock.next(), Some((start + SECOND * 30, Due::Gone)));
    }
}
