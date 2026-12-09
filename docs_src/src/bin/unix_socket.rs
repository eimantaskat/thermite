// Unix sockets exist only on Unix systems, so elsewhere this program is an empty main
#![cfg_attr(not(unix), expect(unused))]

// ANCHOR: imports
use std::error::Error;
use std::future::pending;
use std::time::Duration;

use thermite::{App, RequestInfo, RouteError, Server, ServerError, TrustedProxies, get, routes};
// ANCHOR_END: imports

// ANCHOR: app
#[get("/client")]
async fn read_client(request: RequestInfo) -> String {
    match request.client() {
        Some(client) => format!("{} over {}", client.ip(), request.scheme()),
        None => format!("unknown over {}", request.scheme()),
    }
}

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![read_client])
}
// ANCHOR_END: app

// ANCHOR: bind
#[cfg(unix)]
async fn behind_nginx(path: &str) -> Result<Server, ServerError> {
    let proxies = TrustedProxies::default().with_unix_socket();
    Ok(Server::bind_unix_with_permissions(path, 0o660)
        .await?
        .with_trusted_proxies(proxies)
        .with_keep_alive_timeout(Duration::from_secs(75)))
}
// ANCHOR_END: bind

async fn ctrl_c() {
    if tokio::signal::ctrl_c().await.is_err() {
        pending::<()>().await;
    }
}

// ANCHOR: main
#[cfg(unix)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let app = app()?;
    let server = behind_nginx("/run/app/app.sock").await?;
    server.serve_with_shutdown(app, ctrl_c).await?;
    Ok(())
}
// ANCHOR_END: main

#[cfg(not(unix))]
fn main() {}

// ANCHOR: test
#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::sync::Notify;

    use super::*;

    // a directory of the test's own, removed with whatever is left in it
    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn reads_the_client_nginx_names_and_removes_the_socket_when_stopped()
    -> Result<(), Box<dyn Error>> {
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = Directory(
            std::env::temp_dir().join(format!("docs-unix-{}-{started}", std::process::id())),
        );
        std::fs::create_dir(&directory.0)?;
        let path = directory.0.join("app.sock");
        let app = app()?;
        let server = behind_nginx(path.to_str().ok_or("not UTF-8")?).await?;
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o660
        );
        let stop = Arc::new(Notify::new());
        let stop_requested = Arc::clone(&stop);
        let serving = tokio::spawn(server.serve_with_shutdown(app, move || {
            let stop = Arc::clone(&stop_requested);
            async move { stop.notified().await }
        }));

        let mut stream = UnixStream::connect(&path).await?;
        stream
            .write_all(
                b"GET /client HTTP/1.1\r\nhost: example.com\r\n\
                  x-forwarded-for: 203.0.113.7\r\nx-forwarded-proto: https\r\n\
                  connection: close\r\n\r\n",
            )
            .await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        stop.notify_one();
        serving.await??;

        assert!(response.ends_with("203.0.113.7 over https"), "{response}");
        assert!(!path.exists());
        Ok(())
    }
}
// ANCHOR_END: test
