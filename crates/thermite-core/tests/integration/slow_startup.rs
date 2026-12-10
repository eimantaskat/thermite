use std::error::Error;
use std::future::{Future, ready};
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use thermite_core::{Request, RequestHandler, Response, Server, ServerError};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::support::{Events, TEST_TIMEOUT, TestResult, text_response};

// a startup that waits until the test lets it finish, as one reaching a database might
struct SlowStart {
    events: Events,
    entered: Arc<Notify>,
    finish: Arc<Notify>,
    starts: Result<(), &'static str>,
}

impl RequestHandler for SlowStart {
    fn call(
        self: &Arc<Self>,
        _request: Request,
    ) -> impl Future<Output = Response> + Send + 'static {
        self.events.record("request");
        ready(text_response(StatusCode::OK, ""))
    }

    async fn startup(&self) -> Result<(), Box<dyn Error + Send + Sync>> {
        self.entered.notify_one();
        self.finish.notified().await;
        self.events.record("startup");
        self.starts.map_err(Into::into)
    }

    fn shutdown(&self) -> impl Future<Output = ()> + Send {
        self.events.record("shutdown");
        ready(())
    }
}

struct Starting {
    events: Events,
    finish: Arc<Notify>,
    // like a signal handler that listens only once polled, a request reaches only a server listening for it
    signal: Arc<Notify>,
    serving: JoinHandle<Result<(), ServerError>>,
}

impl Starting {
    async fn start(
        configure: impl FnOnce(Server) -> Server,
        starts: Result<(), &'static str>,
    ) -> Result<Self, Box<dyn Error>> {
        let events = Events::default();
        let entered = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let signal = Arc::new(Notify::new());
        let handler = SlowStart {
            events: events.clone(),
            entered: Arc::clone(&entered),
            finish: Arc::clone(&finish),
            starts,
        };
        let server = configure(Server::bind("127.0.0.1:0").await?);
        let serving = tokio::spawn(server.serve_with_shutdown(handler, {
            let signal = Arc::clone(&signal);
            move || {
                let signal = Arc::clone(&signal);
                async move { signal.notified().await }
            }
        }));
        timeout(TEST_TIMEOUT, entered.notified()).await?;
        Ok(Self {
            events,
            finish,
            signal,
            serving,
        })
    }

    async fn finished(
        self,
    ) -> Result<(Result<(), ServerError>, Vec<&'static str>), Box<dyn Error>> {
        let outcome = timeout(TEST_TIMEOUT, self.serving).await??;
        Ok((outcome, self.events.recorded()))
    }
}

#[tokio::test]
async fn a_shutdown_requested_while_starting_stops_the_server_once_started() -> TestResult {
    let starting = Starting::start(|server| server, Ok(())).await?;

    starting.signal.notify_waiters();
    tokio::time::sleep(Duration::from_millis(50)).await;
    starting.finish.notify_one();
    let (outcome, events) = starting.finished().await?;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(events, ["startup", "shutdown"]);
    Ok(())
}

#[tokio::test]
async fn a_second_shutdown_request_while_starting_stops_without_waiting_for_the_startup()
-> TestResult {
    let starting = Starting::start(|server| server, Ok(())).await?;

    starting.signal.notify_waiters();
    tokio::time::sleep(Duration::from_millis(50)).await;
    starting.signal.notify_waiters();
    let (outcome, events) = starting.finished().await?;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(events, Vec::<&str>::new());
    Ok(())
}

#[tokio::test]
async fn the_shutdown_timeout_bounds_the_wait_for_a_startup_after_a_shutdown_request() -> TestResult
{
    let starting = Starting::start(
        |server| server.with_shutdown_timeout(Duration::from_millis(100)),
        Ok(()),
    )
    .await?;

    starting.signal.notify_waiters();
    let (outcome, events) = starting.finished().await?;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(events, Vec::<&str>::new());
    Ok(())
}

#[tokio::test]
async fn reports_a_startup_that_fails_after_a_shutdown_request() -> TestResult {
    let starting = Starting::start(|server| server, Err("no database")).await?;

    starting.signal.notify_waiters();
    tokio::time::sleep(Duration::from_millis(50)).await;
    starting.finish.notify_one();
    let (outcome, events) = starting.finished().await?;

    assert!(
        matches!(outcome, Err(ServerError::Startup(_))),
        "{outcome:?}"
    );
    assert_eq!(events, ["startup"]);
    Ok(())
}
