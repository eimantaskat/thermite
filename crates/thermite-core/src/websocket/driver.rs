use std::future::{Future, pending};
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::mpsc::{self, OwnedPermit};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

use super::limits::WebSocketLimits;
use super::socket::{Event, Shutdown, Socket};
use super::{CloseCode, Message, WebSocketDisconnect};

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
        let driver = Self {
            socket,
            shutdown,
            clock: Clock::new(limits),
            commands: received,
            messages: Some(messages),
            room: None,
        };
        let handle = Handle {
            commands,
            messages: receiving,
            closed,
        };
        (driver, handle)
    }

    // runs until the handler has finished and let go of its connection, then closes with the code it finished with
    pub(crate) async fn run(mut self, handler: impl Future<Output = CloseCode>) {
        let mut handler = pin!(handler);
        let mut finished = None;
        let mut released = false;
        let code = loop {
            if released && let Some(code) = finished {
                break code;
            }
            let open = !self.socket.is_closed();
            let reading = open && self.room.is_some();
            let due = self.clock.next();
            tokio::select! {
                code = &mut handler, if finished.is_none() => finished = Some(code),
                command = self.commands.recv(), if !released => match command {
                    Some(command) => self.answer(command).await,
                    None => released = true,
                },
                room = reserve(self.messages.as_ref()), if open && self.room.is_none() => match room {
                    Some(room) => {
                        self.room = Some(room);
                        // the handler has every message read so far, so the client is timed again
                        self.clock.restart(Instant::now());
                    }
                    None => self.messages = None,
                },
                event = self.socket.next(), if reading => self.read(event),
                due = sleep_until(due), if reading => self.on_due(due).await,
                () = self.shutdown.requested(), if open => {
                    // like uvicorn, which closes every WebSocket when it shuts down, whatever its handler is doing
                    self.socket.close(CloseCode::SERVICE_RESTART, "").await;
                }
            }
            if self.socket.is_closed() {
                self.room = None;
                self.messages = None;
            }
        };
        self.socket.close(code, "").await;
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

    fn read(&mut self, event: Event) {
        match event {
            Event::Message(message) => {
                if let Some(room) = self.room.take() {
                    room.send(message);
                }
            }
            Event::Pong => self.clock.answered(),
            Event::Other | Event::Closed => {}
        }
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
            Due::Ping => {
                self.clock.pinged(Instant::now());
                let _ = self.write(Write::Ping).await;
            }
        }
    }

    // a client that doesn't take what is written within the ping timeout is taken to be gone, as one that doesn't answer a ping is
    async fn write(&mut self, write: Write) -> Result<(), WebSocketDisconnect> {
        let deadline = self.clock.write_deadline(Instant::now());
        let writing = async {
            match write {
                Write::Message(message) => self.socket.send(message).await,
                Write::Ping => self.socket.ping().await,
            }
        };
        let Some(deadline) = deadline else {
            return writing.await;
        };
        if let Ok(written) = timeout_at(deadline, writing).await {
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
}

// when the client is next pinged, has to answer by, and has to send a message by
#[derive(Debug)]
struct Clock {
    ping_interval: Option<Duration>,
    ping_timeout: Option<Duration>,
    idle_timeout: Option<Duration>,
    next_ping: Option<Instant>,
    answer_by: Option<Instant>,
    quiet_until: Option<Instant>,
}

impl Clock {
    fn new(limits: &WebSocketLimits) -> Self {
        let mut clock = Self {
            ping_interval: limits.ping_interval(),
            ping_timeout: limits.ping_timeout(),
            idle_timeout: limits.idle_timeout(),
            next_ping: None,
            answer_by: None,
            quiet_until: None,
        };
        clock.restart(Instant::now());
        clock
    }

    // the client was just heard from
    fn restart(&mut self, now: Instant) {
        self.next_ping = self.ping_interval.map(|interval| now + interval);
        self.answer_by = None;
        self.quiet_until = self.idle_timeout.map(|timeout| now + timeout);
    }

    fn pinged(&mut self, now: Instant) {
        self.next_ping = self.ping_interval.map(|interval| now + interval);
        self.answer_by = self.ping_timeout.map(|timeout| now + timeout);
    }

    fn answered(&mut self) {
        self.answer_by = None;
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
    fn a_missed_answer_comes_before_a_quiet_client_due_at_the_same_time() {
        let (mut clock, start) = clock(20, 10, 30);

        clock.pinged(start + SECOND * 20);

        assert_eq!(clock.next(), Some((start + SECOND * 30, Due::Gone)));
    }
}
