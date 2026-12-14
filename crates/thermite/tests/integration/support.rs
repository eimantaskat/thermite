use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use thermite::{App, Server, ServerError, StatusCode};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub type TestResult = Result<(), Box<dyn Error>>;

// what the document answers once the docs are on, which only the `openapi` feature serves
pub const DOCS_STATUS: StatusCode = if cfg!(feature = "openapi") {
    StatusCode::OK
} else {
    StatusCode::NOT_FOUND
};

// under serde_json's `arbitrary_precision`, which keeps a number's text, the core validates every body and calls no decoder
pub fn decoders_run() -> bool {
    serde_json::from_str::<serde_json::Number>("1.50")
        .is_ok_and(|number| number.to_string() != "1.50")
}

// what a docs page answers once named, which only the `docs-ui` feature serves
#[cfg(feature = "websocket")]
pub const PAGE_STATUS: StatusCode = if cfg!(feature = "docs-ui") {
    StatusCode::OK
} else {
    StatusCode::NOT_FOUND
};

// the usual docs paths: the document at /openapi.json and, with `docs-ui`, Swagger UI at /docs and ReDoc at /redoc
pub fn with_docs(app: App) -> App {
    #[cfg(feature = "docs-ui")]
    let app = app.docs(
        thermite::DocsPaths::new()
            .swagger_ui("/docs")
            .redoc("/redoc"),
    );
    #[cfg(all(feature = "openapi", not(feature = "docs-ui")))]
    let app = app.docs(thermite::DocsPaths::new());
    app
}

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

pub struct RunningServer {
    address: SocketAddr,
    shutdown: Arc<Notify>,
    task: JoinHandle<Result<(), ServerError>>,
}

impl RunningServer {
    pub async fn start(app: App) -> Result<Self, ServerError> {
        Self::start_with(app, |server| server).await
    }

    pub async fn start_with(
        app: App,
        configure: impl FnOnce(Server) -> Server,
    ) -> Result<Self, ServerError> {
        let server = configure(Server::bind("127.0.0.1:0").await?);
        let address = server.local_address()?;
        let shutdown = Arc::new(Notify::new());
        let task = tokio::spawn(server.serve_with_shutdown(app, {
            let shutdown = Arc::clone(&shutdown);
            move || {
                let shutdown = Arc::clone(&shutdown);
                async move { shutdown.notified().await }
            }
        }));
        Ok(Self {
            address,
            shutdown,
            task,
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    pub async fn stop(self) -> TestResult {
        self.shutdown.notify_one();
        timeout(TEST_TIMEOUT, self.task).await???;
        Ok(())
    }
}
