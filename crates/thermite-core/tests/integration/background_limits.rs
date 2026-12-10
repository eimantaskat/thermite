#![allow(clippy::expect_used)]
use std::error::Error;
use std::future::{pending, ready};
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use thermite_core::{
    BackgroundTasks, Request, Response, Server, ServerError, ServerSetting, attach_background_tasks,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::support::{Events, RunningServer, TEST_TIMEOUT, TestResult, text_response};

// long enough that an answer would have come, short enough to keep the tests quick
const NO_ANSWER_WITHIN: Duration = Duration::from_millis(300);

// a task that panics is what one of these tests is about
#[allow(clippy::panic)]
fn fail() {
    panic!("task failed");
}

// adds `task` from a task of the response's own, once they are running
fn add_while_running(
    tasks: &BackgroundTasks,
    task: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let more = tasks.clone();
    tasks
        .add(async move {
            more.add(task)
                .expect("a list still running takes every task");
        })
        .expect("a list not yet finished takes every task");
}

// each path adds its own tasks to the response
fn adding_tasks(
    events: &Events,
    release: &Arc<Semaphore>,
) -> impl Fn(Request) -> std::future::Ready<Response> + Send + Sync + 'static {
    let events = events.clone();
    let release = Arc::clone(release);
    move |request: Request| {
        let tasks = BackgroundTasks::new();
        let (first, second) = (events.clone(), events.clone());
        match request.uri().path() {
            "/waits" => {
                let release = Arc::clone(&release);
                tasks
                    .add(async move {
                        if let Ok(permit) = release.acquire().await {
                            permit.forget();
                        }
                        first.record("released");
                    })
                    .expect("a list not yet finished takes every task");
            }
            "/endless" => {
                tasks
                    .add(pending())
                    .expect("a list not yet finished takes every task");
                tasks
                    .add(async move { second.record("after the endless task") })
                    .expect("a list not yet finished takes every task");
            }
            "/sleeps" => tasks
                .add(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    first.record("slept");
                })
                .expect("a list not yet finished takes every task"),
            "/sleeps-twice" => {
                tasks
                    .add(async move {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        first.record("first slept");
                    })
                    .expect("a list not yet finished takes every task");
                tasks
                    .add(async move {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        second.record("second slept");
                    })
                    .expect("a list not yet finished takes every task");
            }
            "/adds-waiting" => {
                let release = Arc::clone(&release);
                add_while_running(&tasks, async move {
                    if let Ok(permit) = release.acquire().await {
                        permit.forget();
                    }
                    first.record("added task released");
                });
            }
            "/adds-endless" => {
                add_while_running(&tasks, pending());
                add_while_running(&tasks, async move {
                    second.record("after the added endless task");
                });
            }
            "/adds-panicking" => {
                add_while_running(&tasks, async { fail() });
                add_while_running(&tasks, async move {
                    second.record("after the added panic");
                });
            }
            _ => {}
        }
        let mut response = text_response(StatusCode::OK, "ok");
        attach_background_tasks(&mut response, tasks);
        ready(response)
    }
}

async fn start(configure: impl FnOnce(Server) -> Server) -> Result<Running, ServerError> {
    let events = Events::default();
    let release = Arc::new(Semaphore::new(0));
    let server =
        RunningServer::start_configured(configure, adding_tasks(&events, &release)).await?;
    Ok(Running {
        server,
        events,
        release,
    })
}

struct Running {
    server: RunningServer,
    events: Events,
    release: Arc<Semaphore>,
}

impl Running {
    async fn connect(&self) -> Result<TcpStream, Box<dyn Error>> {
        Ok(TcpStream::connect(self.server.address).await?)
    }

    async fn stop(self) -> TestResult {
        // lets every waiting task end, so the shutdown doesn't wait on them
        self.release.add_permits(Semaphore::MAX_PERMITS / 2);
        self.server.stop().await
    }
}

async fn send(stream: &mut TcpStream, path: &str) -> TestResult {
    let request = format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n");
    Ok(stream.write_all(request.as_bytes()).await?)
}

// the response to a request on a keep-alive connection, whose body is "ok"
async fn read_answer(stream: &mut TcpStream) -> Result<String, Box<dyn Error>> {
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\nok") {
        let mut chunk = [0; 1024];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err("the connection closed".into());
        }
        response.extend_from_slice(&chunk[..read]);
    }
    Ok(String::from_utf8(response)?)
}

async fn answered(stream: &mut TcpStream, path: &str) -> TestResult {
    send(stream, path).await?;
    let answer = timeout(TEST_TIMEOUT, read_answer(stream)).await??;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    Ok(())
}

async fn assert_waiting(stream: &mut TcpStream) -> TestResult {
    let read = timeout(NO_ANSWER_WITHIN, read_answer(stream)).await;
    assert!(read.is_err(), "answered past the background task limit");
    Ok(())
}

#[tokio::test]
async fn takes_requests_up_to_the_background_task_limit_and_waits_one_past_it() -> TestResult {
    let running = start(|server| server.with_background_task_limit(2)).await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/waits").await?;
    answered(&mut stream, "/waits").await?;
    send(&mut stream, "/").await?;
    assert_waiting(&mut stream).await?;
    running.release.add_permits(1);
    let answer = timeout(TEST_TIMEOUT, read_answer(&mut stream)).await??;

    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(running.events.recorded(), ["released"]);
    running.stop().await
}

#[tokio::test]
async fn takes_16_responses_with_tasks_on_a_connection_by_default() -> TestResult {
    let running = start(|server| server).await?;
    let mut stream = running.connect().await?;

    for _ in 0..16 {
        answered(&mut stream, "/waits").await?;
    }
    send(&mut stream, "/waits").await?;
    assert_waiting(&mut stream).await?;
    running.release.add_permits(1);
    let answer = timeout(TEST_TIMEOUT, read_answer(&mut stream)).await??;

    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    running.stop().await
}

#[tokio::test]
async fn takes_any_number_of_responses_with_tasks_when_the_limit_is_off() -> TestResult {
    let running = start(|server| server.with_background_task_limit(None)).await?;
    let mut stream = running.connect().await?;

    for _ in 0..20 {
        answered(&mut stream, "/waits").await?;
    }

    running.stop().await
}

#[tokio::test]
async fn a_response_without_tasks_takes_no_place() -> TestResult {
    let running = start(|server| server.with_background_task_limit(2)).await?;
    let mut stream = running.connect().await?;

    for _ in 0..3 {
        answered(&mut stream, "/").await?;
    }
    answered(&mut stream, "/waits").await?;
    answered(&mut stream, "/waits").await?;
    send(&mut stream, "/").await?;
    assert_waiting(&mut stream).await?;

    running.stop().await
}

#[tokio::test]
async fn holds_back_a_request_pipelined_behind_one_that_takes_the_last_place() -> TestResult {
    let running = start(|server| server.with_background_task_limit(1)).await?;
    let mut stream = running.connect().await?;

    stream
        .write_all(
            b"GET /waits HTTP/1.1
host: x

GET / HTTP/1.1
host: x

",
        )
        .await?;
    let first = timeout(TEST_TIMEOUT, read_answer(&mut stream)).await??;
    assert_waiting(&mut stream).await?;
    running.release.add_permits(1);
    let second = timeout(TEST_TIMEOUT, read_answer(&mut stream)).await??;

    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(second.starts_with("HTTP/1.1 200"), "{second}");
    running.stop().await
}

#[tokio::test]
async fn a_connection_at_its_limit_does_not_hold_up_another() -> TestResult {
    let running = start(|server| server.with_background_task_limit(1)).await?;
    let mut first = running.connect().await?;
    let mut second = running.connect().await?;

    answered(&mut first, "/waits").await?;
    send(&mut first, "/").await?;
    assert_waiting(&mut first).await?;
    answered(&mut second, "/waits").await?;

    running.stop().await
}

#[tokio::test]
async fn drops_the_tasks_left_past_the_background_task_timeout() -> TestResult {
    let running = start(|server| {
        server
            .with_background_task_limit(1)
            .with_background_task_timeout(Duration::from_millis(100))
    })
    .await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/endless").await?;
    // waits for the endless task's place until the timeout gives it back
    answered(&mut stream, "/").await?;

    assert_eq!(running.events.recorded(), Vec::<&str>::new());
    running.stop().await
}

#[tokio::test]
async fn the_background_task_timeout_holds_for_all_of_a_responses_tasks() -> TestResult {
    let running = start(|server| {
        server
            .with_background_task_limit(1)
            .with_background_task_timeout(Duration::from_millis(200))
    })
    .await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/sleeps-twice").await?;
    answered(&mut stream, "/").await?;

    // each task alone is within the timeout, the two together are not
    assert_eq!(running.events.recorded(), ["first slept"]);
    running.stop().await
}

#[tokio::test]
async fn runs_tasks_whole_within_the_background_task_timeout_or_without_one() -> TestResult {
    for task_timeout in [Some(Duration::from_secs(1)), None] {
        let running = start(|server| {
            server
                .with_background_task_limit(1)
                .with_background_task_timeout(task_timeout)
        })
        .await?;
        let mut stream = running.connect().await?;

        answered(&mut stream, "/sleeps").await?;
        answered(&mut stream, "/").await?;

        assert_eq!(running.events.recorded(), ["slept"], "{task_timeout:?}");
        running.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn serves_with_the_largest_background_task_limit() -> TestResult {
    let running = start(|server| server.with_background_task_limit(Semaphore::MAX_PERMITS)).await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/sleeps").await?;

    running.stop().await
}

#[tokio::test]
async fn refuses_to_serve_with_a_background_task_limit_out_of_range() -> TestResult {
    for limit in [0, Semaphore::MAX_PERMITS + 1] {
        let server = Server::bind("127.0.0.1:0")
            .await?
            .with_background_task_limit(limit);

        let outcome = timeout(
            TEST_TIMEOUT,
            server.serve(|_request: Request| ready(text_response(StatusCode::OK, "ok"))),
        )
        .await?;

        assert!(
            matches!(
                outcome,
                Err(ServerError::LimitOutOfRange {
                    setting: ServerSetting::BackgroundTaskLimit,
                    limit: refused,
                    smallest: 1,
                    largest: Semaphore::MAX_PERMITS,
                }) if refused == limit
            ),
            "{outcome:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_task_added_while_the_tasks_run_holds_the_response_s_place() -> TestResult {
    let running = start(|server| server.with_background_task_limit(1)).await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/adds-waiting").await?;
    send(&mut stream, "/").await?;
    assert_waiting(&mut stream).await?;
    running.release.add_permits(1);
    let answer = timeout(TEST_TIMEOUT, read_answer(&mut stream)).await??;

    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(running.events.recorded(), ["added task released"]);
    running.stop().await
}

#[tokio::test]
async fn the_background_task_timeout_cuts_off_a_task_added_while_the_tasks_run() -> TestResult {
    let running = start(|server| {
        server
            .with_background_task_limit(1)
            .with_background_task_timeout(Duration::from_millis(100))
    })
    .await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/adds-endless").await?;
    answered(&mut stream, "/").await?;

    assert_eq!(running.events.recorded(), Vec::<&str>::new());
    running.stop().await
}

#[tokio::test]
async fn a_panic_in_a_task_added_while_the_tasks_run_is_caught() -> TestResult {
    let running = start(|server| server.with_background_task_limit(1)).await?;
    let mut stream = running.connect().await?;

    answered(&mut stream, "/adds-panicking").await?;
    answered(&mut stream, "/").await?;
    answered(&mut stream, "/sleeps").await?;
    answered(&mut stream, "/").await?;

    assert_eq!(running.events.recorded(), ["slept"]);
    running.stop().await
}
