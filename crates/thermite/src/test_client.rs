mod test_multipart;
mod test_request;
mod test_response;
mod test_websocket;

use http::Method;
use thermite_core::{InProcessServer, ServerError};

use crate::app::App;

pub use test_multipart::TestMultipart;
pub use test_request::{TestRequest, TestRequestError};
pub use test_response::{TestResponse, TestStreamingResponse};
pub use test_websocket::{TestWebSocket, TestWebSocketError, TestWebSocketRequest};

/// Sends requests to an app in process, like FastAPI's `TestClient`, without a socket.
///
/// The app starts in [`start`](Self::start), like entering `with TestClient(app)`, and its
/// resources stop in [`stop`](Self::stop). A panic in a handler fails the test with its own
/// message, unless the client [catches panics](Self::catch_panics).
///
/// ```
/// use serde::{Deserialize, Serialize};
/// use thermite::{App, Json, Model, RouteError, StatusCode, TestClient, Value, post, routes};
///
/// #[derive(Deserialize, Serialize, Model)]
/// struct Item {
///     name: String,
/// }
///
/// #[post("/items")]
/// async fn create_item(Json(item): Json<Item>) -> Json<Item> {
///     Json(item)
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().routes(routes![create_item])
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let client = TestClient::start(app()?).await?;
///
/// let created = client
///     .post("/items")
///     .json(&serde_json::json!({ "name": "Foo" }))
///     .send()
///     .await?;
/// assert_eq!(created.status(), StatusCode::OK);
///
/// let invalid = client.post("/items").json(&serde_json::json!({})).send().await?;
/// assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
/// let body: Value = invalid.json()?;
/// assert_eq!(body["detail"][0]["type"], "missing");
///
/// client.stop().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct TestClient {
    server: InProcessServer<App>,
}

impl TestClient {
    /// Starts the app, its resources included.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::Startup`] when the app fails to start.
    pub async fn start(app: App) -> Result<Self, ServerError> {
        Ok(Self {
            server: InProcessServer::start(app).await?,
        })
    }

    /// The largest request body in bytes, as [`Server::with_body_limit`](crate::Server::with_body_limit) sets it.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.server = self.server.with_body_limit(bytes);
        self
    }

    /// Sends every request as if through a proxy that strips `path`, as [`Server::with_root_path`](crate::Server::with_root_path) sets it, like FastAPI's `TestClient(app, root_path=...)`.
    ///
    /// Requests still name the paths without the prefix.
    #[must_use]
    pub fn with_root_path(mut self, path: impl AsRef<str>) -> Self {
        self.server = self.server.with_root_path(path);
        self
    }

    /// Answers a panic in a handler with the server's 500, instead of failing the test with it.
    #[must_use]
    pub fn catch_panics(mut self) -> Self {
        self.server = self.server.catch_panics();
        self
    }

    /// A request with `method` for `path`, which may hold a query string, such as `/items?q=foo`.
    pub fn request(&self, method: Method, path: impl Into<String>) -> TestRequest<'_> {
        TestRequest::new(&self.server, method, path.into())
    }

    /// A GET request for `path`.
    pub fn get(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::GET, path)
    }

    /// A POST request for `path`.
    pub fn post(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::POST, path)
    }

    /// A PUT request for `path`.
    pub fn put(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::PUT, path)
    }

    /// A PATCH request for `path`.
    pub fn patch(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::PATCH, path)
    }

    /// A DELETE request for `path`.
    pub fn delete(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::DELETE, path)
    }

    /// A HEAD request for `path`, answered without a body.
    pub fn head(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::HEAD, path)
    }

    /// An OPTIONS request for `path`.
    pub fn options(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::OPTIONS, path)
    }

    /// A TRACE request for `path`.
    pub fn trace(&self, path: impl Into<String>) -> TestRequest<'_> {
        self.request(Method::TRACE, path)
    }

    /// A WebSocket handshake for `path`, like `websocket_connect`, with the headers Starlette's `TestClient` sends.
    pub fn websocket(&self, path: impl Into<String>) -> TestWebSocketRequest<'_> {
        TestWebSocketRequest::new(self.request(Method::GET, path))
    }

    /// Stops the app's resources, like leaving `with TestClient(app)`.
    pub async fn stop(self) {
        self.server.stop().await;
    }
}
