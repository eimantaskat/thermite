use std::error::Error;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use full_app::{Settings, app};
use thermite::Server;
use tokio::sync::Notify;

#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
#[cfg(windows)]
use tokio::signal::windows::{CtrlC, ctrl_c};

// ANCHOR: main
// docker stop kills the container 10 seconds after SIGTERM, so the shutdown ends before that
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt().init();
    let settings = Settings::from_env()?;
    let shutdown = listen_for_shutdown()?;
    let server = Server::bind(settings.address.as_str())
        .await?
        .with_header_read_timeout(settings.header_read_timeout)
        .with_shutdown_timeout(SHUTDOWN_TIMEOUT);
    tracing::info!(address = %server.local_address()?, "serving");
    server
        .serve_with_shutdown(app(settings)?, move || {
            let shutdown = Arc::clone(&shutdown);
            async move { shutdown.notified().await }
        })
        .await?;
    Ok(())
}
// ANCHOR_END: main

// ANCHOR: shutdown
// listening starts before the server does, since a signal that comes first would kill the process outright
fn listen_for_shutdown() -> io::Result<Arc<Notify>> {
    let mut signals = Signals::new()?;
    let requested = Arc::new(Notify::new());
    let notify = Arc::clone(&requested);
    tokio::spawn(async move {
        while signals.next().await {
            notify.notify_one();
        }
    });
    Ok(requested)
}

// Ctrl+C in a terminal, SIGTERM from docker stop or Kubernetes
#[cfg(unix)]
struct Signals {
    interrupt: Signal,
    terminate: Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn next(&mut self) -> bool {
        tokio::select! {
            received = self.interrupt.recv() => received.is_some(),
            received = self.terminate.recv() => received.is_some(),
        }
    }
}

#[cfg(windows)]
struct Signals(CtrlC);

#[cfg(windows)]
impl Signals {
    fn new() -> io::Result<Self> {
        Ok(Self(ctrl_c()?))
    }

    async fn next(&mut self) -> bool {
        self.0.recv().await.is_some()
    }
}
// ANCHOR_END: shutdown
