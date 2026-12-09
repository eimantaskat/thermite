use std::error::Error;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::StatusCode;
use thermite_core::{
    Request, RequestHandler, Response, Server, ServerError, TrustedProxies, client_address, scheme,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::support::{TEST_TIMEOUT, TestResult, text_response};

// long enough that an answer would have come, short enough to keep the tests quick
const NO_ANSWER_WITHIN: Duration = Duration::from_millis(300);

const PLAIN: &[u8] = b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";

const FORWARDED: &[u8] = b"GET / HTTP/1.1\r\nhost: x\r\nx-forwarded-for: 1.2.3.4\r\nx-forwarded-proto: https\r\nconnection: close\r\n\r\n";

static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

// a directory of the test's own, removed with whatever is left in it
struct Directory(PathBuf);

impl Directory {
    fn new() -> io::Result<Self> {
        Self::under(&std::env::temp_dir())
    }

    fn under(parent: &Path) -> io::Result<Self> {
        let number = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("thermite-unix-{}-{number}", std::process::id()));
        // a directory left by an earlier run with the same process id
        match std::fs::remove_dir_all(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn socket(&self) -> PathBuf {
        self.0.join("app.sock")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct RunningUnixServer {
    shutdown: Arc<Notify>,
    task: JoinHandle<Result<(), ServerError>>,
}

impl RunningUnixServer {
    fn start(server: Server, handler: impl RequestHandler) -> Self {
        let shutdown = Arc::new(Notify::new());
        let task = tokio::spawn(server.serve_with_shutdown(handler, {
            let shutdown = Arc::clone(&shutdown);
            move || {
                let shutdown = Arc::clone(&shutdown);
                async move { shutdown.notified().await }
            }
        }));
        Self { shutdown, task }
    }

    async fn stop(self) -> TestResult {
        self.shutdown.notify_one();
        timeout(TEST_TIMEOUT, self.task).await???;
        Ok(())
    }
}

fn reporting_client() -> impl RequestHandler {
    |request: Request| async move {
        let report = format!("{:?} {}", client_address(&request), scheme(&request));
        Response::new(Bytes::from(report).into())
    }
}

fn answering_ok() -> impl RequestHandler {
    |_request: Request| async { text_response(StatusCode::OK, "ok") }
}

async fn send(path: &Path, request: &[u8]) -> Result<String, Box<dyn Error>> {
    let mut stream = UnixStream::connect(path).await?;
    stream.write_all(request).await?;
    let mut response = Vec::new();
    timeout(TEST_TIMEOUT, stream.read_to_end(&mut response)).await??;
    Ok(String::from_utf8(response)?)
}

// root ignores the permissions some tests rely on; the real user id is the second field of Uid
fn running_as_root() -> io::Result<bool> {
    let status = match std::fs::read_to_string("/proc/self/status") {
        Ok(status) => status,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().next())
        == Some("0"))
}

fn mode_of(path: &Path) -> io::Result<u32> {
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o7777)
}

fn bind_error(returned: Result<Server, ServerError>) -> Result<io::Error, Box<dyn Error>> {
    match returned {
        Ok(_) => Err("bound where it should have been refused".into()),
        Err(ServerError::Bind { source, .. }) => Ok(source),
        Err(error) => Err(format!("unexpected error: {error:?}").into()),
    }
}

fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[tokio::test]
async fn serves_through_a_unix_socket_whose_peer_has_no_address() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path).await?;
    assert_eq!(server.local_path(), Some(path.as_path()));
    assert!(matches!(
        server.local_address(),
        Err(ServerError::LocalAddress(error)) if error.kind() == io::ErrorKind::Unsupported
    ));
    let server = RunningUnixServer::start(server, reporting_client());

    let response = send(&path, PLAIN).await?;

    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(body(&response), "None http");
    server.stop().await
}

#[tokio::test]
async fn ignores_proxy_headers_on_a_unix_socket_by_default() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, reporting_client());

    let response = send(&path, FORWARDED).await?;

    assert_eq!(body(&response), "None http");
    server.stop().await
}

#[tokio::test]
async fn refuses_to_serve_a_unix_socket_trusting_only_addresses() -> TestResult {
    for proxies in [TrustedProxies::any(), TrustedProxies::new(["10.0.0.0/8"])?] {
        let directory = Directory::new()?;
        let path = directory.socket();
        let server = Server::bind_unix(&path)
            .await?
            .with_trusted_proxies(proxies);

        let returned = server.serve(answering_ok()).await;

        let Err(error @ ServerError::UnixSocketNotTrusted) = returned else {
            return Err(format!("unexpected outcome: {returned:?}").into());
        };
        assert!(error.to_string().contains("with_unix_socket"), "{error}");
        assert!(!path.exists());
    }
    Ok(())
}

#[tokio::test]
async fn refuses_to_serve_a_tcp_address_trusting_a_unix_socket() -> TestResult {
    let server = Server::bind("127.0.0.1:0")
        .await?
        .with_trusted_proxies(TrustedProxies::default().with_unix_socket());

    let returned = server.serve(answering_ok()).await;

    assert!(
        matches!(returned, Err(ServerError::UnixSocketTrustedOnTcp)),
        "{returned:?}"
    );
    Ok(())
}

#[tokio::test]
async fn walks_the_forwarded_addresses_past_trusted_proxies_on_a_unix_socket() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let proxies = TrustedProxies::new(["10.0.0.0/8"])?.with_unix_socket();
    let server = Server::bind_unix(&path)
        .await?
        .with_trusted_proxies(proxies);
    let server = RunningUnixServer::start(server, reporting_client());

    let response = send(
        &path,
        b"GET / HTTP/1.1\r\nhost: x\r\nx-forwarded-for: 1.2.3.4, 5.6.7.8, 10.2.2.2\r\nconnection: close\r\n\r\n",
    )
    .await?;

    assert_eq!(body(&response), "Some(5.6.7.8:0) http");
    server.stop().await
}

#[tokio::test]
async fn believes_proxy_headers_on_a_unix_socket_once_told_to() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path)
        .await?
        .with_trusted_proxies(TrustedProxies::default().with_unix_socket());
    let server = RunningUnixServer::start(server, reporting_client());

    let response = send(&path, FORWARDED).await?;

    assert_eq!(body(&response), "Some(1.2.3.4:0) https");
    server.stop().await
}

#[tokio::test]
async fn refuses_a_path_where_a_file_already_is() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    std::fs::write(&path, "kept")?;
    let stale = directory.0.join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale)?);

    for taken in [&path, &stale] {
        let Err(error) = Server::bind_unix(taken).await else {
            return Err(format!("bound to {} where a file was", taken.display()).into());
        };
        let ServerError::Bind { address, source } = &error else {
            return Err(format!("unexpected error: {error:?}").into());
        };
        assert_eq!(address, &taken.display().to_string());
        assert_eq!(source.kind(), io::ErrorKind::AddrInUse);
        assert!(taken.exists());
    }
    assert_eq!(std::fs::read_to_string(&path)?, "kept");
    Ok(())
}

#[tokio::test]
async fn removes_its_socket_file_when_it_shuts_down() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, answering_ok());
    assert!(path.exists());

    server.stop().await?;

    assert!(!path.exists());
    Server::bind_unix(&path).await?;
    Ok(())
}

#[tokio::test]
async fn leaves_a_file_that_took_the_place_of_its_socket() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, answering_ok());
    std::fs::remove_file(&path)?;
    std::fs::write(&path, "another")?;

    server.stop().await?;

    assert_eq!(std::fs::read_to_string(&path)?, "another");
    Ok(())
}

#[tokio::test]
async fn shuts_down_when_its_socket_file_is_already_gone() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, answering_ok());
    std::fs::remove_file(&path)?;

    server.stop().await?;

    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn shuts_down_when_it_cannot_remove_its_socket_file() -> TestResult {
    if running_as_root()? {
        return Ok(());
    }
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, answering_ok());
    std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o555))?;

    let stopped = server.stop().await;

    std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o755))?;
    stopped
}

// the directory's mode while the server stops: 0o555 lets the file be checked but not removed, 0o000 not even checked
async fn stop_with_directory_mode(mode: u32, gracefully: bool) -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path).await?;
    let (running, idle) = if gracefully {
        (Some(RunningUnixServer::start(server, answering_ok())), None)
    } else {
        (None, Some(server))
    };
    std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(mode))?;

    drop(idle);
    let stopped = if let Some(running) = running {
        running.stop().await
    } else {
        Ok(())
    };

    std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o755))?;
    stopped?;
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn leaves_its_socket_file_when_it_cannot_check_or_remove_it() -> TestResult {
    if running_as_root()? {
        return Ok(());
    }
    for (mode, gracefully) in [(0o000, true), (0o000, false), (0o555, false)] {
        stop_with_directory_mode(mode, gracefully).await?;
    }
    Ok(())
}

#[tokio::test]
async fn removes_its_socket_file_when_it_returns_before_serving() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path).await?.with_connection_limit(0);

    let returned = server.serve(answering_ok()).await;

    assert!(matches!(returned, Err(ServerError::LimitOutOfRange { .. })));
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn finishes_requests_in_flight_on_a_unix_socket_before_shutting_down() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler = {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        move |_request: Request| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            async move {
                started.notify_one();
                release.notified().await;
                text_response(StatusCode::OK, "finished")
            }
        }
    };
    let server = RunningUnixServer::start(Server::bind_unix(&path).await?, handler);

    let request = tokio::spawn({
        let path = path.clone();
        async move { send(&path, PLAIN).await.map_err(|error| error.to_string()) }
    });
    timeout(TEST_TIMEOUT, started.notified()).await?;
    server.shutdown.notify_one();
    // the file goes as the server stops accepting, while the request is still in flight
    timeout(TEST_TIMEOUT, async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(
        !server.task.is_finished(),
        "shut down with a request in flight"
    );

    release.notify_one();
    let response = timeout(TEST_TIMEOUT, request).await???;
    assert_eq!(body(&response), "finished");
    timeout(TEST_TIMEOUT, server.task).await???;
    Ok(())
}

#[tokio::test]
async fn stops_accepting_on_a_unix_socket_at_the_connection_limit() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path).await?.with_connection_limit(1);
    let server = RunningUnixServer::start(server, answering_ok());

    let mut first = UnixStream::connect(&path).await?;
    first
        .write_all(b"GET / HTTP/1.1\r\nhost: x\r\n\r\n")
        .await?;
    let mut answer = [0; 1024];
    let read = timeout(TEST_TIMEOUT, first.read(&mut answer)).await??;
    assert!(answer[..read].starts_with(b"HTTP/1.1 200"));
    let mut second = UnixStream::connect(&path).await?;
    second.write_all(PLAIN).await?;
    let waited = timeout(NO_ANSWER_WITHIN, second.read(&mut [0; 1])).await;
    assert!(waited.is_err(), "answered past the connection limit");
    drop(first);
    let mut response = Vec::new();
    timeout(TEST_TIMEOUT, second.read_to_end(&mut response)).await??;

    assert!(response.starts_with(b"HTTP/1.1 200"));
    server.stop().await
}

#[tokio::test]
async fn serves_on_a_unix_listener_made_elsewhere_and_leaves_its_file() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    let server = Server::from_std_unix(listener).await?;
    assert_eq!(server.local_path(), Some(path.as_path()));
    let server = RunningUnixServer::start(server, answering_ok());

    let response = send(&path, PLAIN).await?;
    server.stop().await?;

    assert_eq!(body(&response), "ok");
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn names_no_path_for_a_server_on_a_tcp_address() -> TestResult {
    let server = Server::bind("127.0.0.1:0").await?;

    assert_eq!(server.local_path(), None);
    Ok(())
}

#[cfg(feature = "websocket")]
mod websocket {
    use futures_util::{SinkExt, StreamExt};
    use http::Method;
    use thermite_core::{Arguments, RouteDescription, Router, Server, WebSocket};
    use tokio::net::UnixStream;
    use tokio::time::timeout;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

    use super::{Directory, RunningUnixServer};
    use crate::support::{TEST_TIMEOUT, TestResult};

    async fn echo(_: thermite_core::Request, _: Arguments, socket: WebSocket) {
        let Ok(mut connection) = socket.accept().await else {
            return;
        };
        while let Ok(message) = connection.receive().await {
            if connection.send(message).await.is_err() {
                return;
            }
        }
    }

    #[tokio::test]
    async fn upgrades_a_websocket_over_a_unix_socket_and_closes_it_with_1012_on_shutdown()
    -> TestResult {
        let directory = Directory::new()?;
        let path = directory.socket();
        let mut router = Router::new();
        router.websocket(RouteDescription::new(Method::GET, "/ws"), echo)?;
        let server = RunningUnixServer::start(Server::bind_unix(&path).await?, router);

        let stream = UnixStream::connect(&path).await?;
        let request = "ws://localhost/ws".into_client_request()?;
        let (mut socket, response) = tokio_tungstenite::client_async(request, stream).await?;
        assert_eq!(response.status(), http::StatusCode::SWITCHING_PROTOCOLS);
        socket
            .send(tungstenite::Message::text("over a socket"))
            .await?;
        let echoed = timeout(TEST_TIMEOUT, socket.next())
            .await?
            .ok_or("closed")??;
        assert_eq!(echoed, tungstenite::Message::text("over a socket"));

        server.shutdown.notify_one();
        let mut code = None;
        while let Some(received) = timeout(TEST_TIMEOUT, socket.next()).await? {
            if let tungstenite::Message::Close(frame) = received? {
                code = frame.map(|frame| frame.code);
            }
        }
        assert_eq!(code, Some(CloseCode::Restart));
        timeout(TEST_TIMEOUT, server.task).await???;
        Ok(())
    }
}

#[tokio::test]
async fn makes_its_socket_writable_by_its_owner_only_by_default() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();

    let _server = Server::bind_unix(&path).await?;

    assert_eq!(mode_of(&path)?, 0o600);
    Ok(())
}

#[tokio::test]
async fn gives_its_socket_the_permissions_asked_for() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();

    let _server = Server::bind_unix_with_permissions(&path, 0o660).await?;

    assert_eq!(mode_of(&path)?, 0o660);
    Ok(())
}

#[tokio::test]
async fn refuses_permissions_past_0o777_before_making_the_socket() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();

    let returned = Server::bind_unix_with_permissions(&path, 0o4660).await;

    let Err(error @ ServerError::SocketPermissions { mode: 0o4660 }) = returned else {
        return Err(format!("unexpected outcome: {returned:?}").into());
    };
    assert_eq!(
        error.to_string(),
        "the socket permissions 0o4660 have bits outside 0o777"
    );
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn refuses_a_path_no_socket_can_be_made_at() -> TestResult {
    let directory = Directory::new()?;
    let too_long = directory.0.join("s".repeat(120));
    let missing_parent = directory.0.join("missing").join("app.sock");
    let a_directory = directory.0.join("directory");
    std::fs::create_dir(&a_directory)?;
    let dangling = directory.0.join("link.sock");
    let target = directory.0.join("target.sock");
    std::os::unix::fs::symlink(&target, &dangling)?;

    assert_eq!(
        bind_error(Server::bind_unix(&too_long).await)?.kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        bind_error(Server::bind_unix(&missing_parent).await)?.kind(),
        io::ErrorKind::NotFound
    );
    for taken in [&a_directory, &dangling] {
        assert_eq!(
            bind_error(Server::bind_unix(taken).await)?.kind(),
            io::ErrorKind::AddrInUse
        );
    }

    assert!(!too_long.exists());
    assert!(a_directory.is_dir());
    assert!(dangling.is_symlink());
    assert!(!target.exists());
    Ok(())
}

#[tokio::test]
async fn makes_a_relative_path_absolute_as_it_binds() -> TestResult {
    let directory = Directory::under(&std::env::current_dir()?)?;
    let name = directory.0.file_name().ok_or("no file name")?;
    let relative = Path::new(name).join("app.sock");

    let server = Server::bind_unix(&relative).await?;

    assert_eq!(server.local_path(), Some(directory.socket().as_path()));
    drop(server);
    assert!(!directory.socket().exists());
    Ok(())
}

#[tokio::test]
async fn removes_its_socket_file_when_the_handler_fails_to_start() -> TestResult {
    struct FailingToStart;

    impl RequestHandler for FailingToStart {
        fn call(
            self: &Arc<Self>,
            _request: Request,
        ) -> impl std::future::Future<Output = Response> + Send + 'static {
            std::future::ready(text_response(StatusCode::OK, "ok"))
        }

        fn startup(
            &self,
        ) -> impl std::future::Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send
        {
            std::future::ready(Err("no database".into()))
        }
    }

    let directory = Directory::new()?;
    let path = directory.socket();
    let server = Server::bind_unix(&path).await?;

    let returned = server.serve(FailingToStart).await;

    assert!(
        matches!(returned, Err(ServerError::Startup(_))),
        "{returned:?}"
    );
    assert!(!path.exists());
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn names_no_path_for_a_listener_made_elsewhere_without_one() -> TestResult {
    use std::os::linux::net::SocketAddrExt;

    let name = format!("thermite-abstract-{}", std::process::id());
    let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
    let listener = std::os::unix::net::UnixListener::bind_addr(&address)?;

    let server = Server::from_std_unix(listener).await?;

    assert_eq!(server.local_path(), None);
    Ok(())
}

#[tokio::test]
async fn removes_its_socket_file_when_dropped_without_serving_or_aborted() -> TestResult {
    let directory = Directory::new()?;
    let path = directory.socket();

    drop(Server::bind_unix(&path).await?);
    assert!(!path.exists());
    let serving = tokio::spawn(Server::bind_unix(&path).await?.serve(answering_ok()));
    serving.abort();
    assert!(serving.await.is_err_and(|error| error.is_cancelled()));

    assert!(!path.exists());
    Server::bind_unix(&path).await?;
    Ok(())
}
