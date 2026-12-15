mod cookie_jar;
mod test_cookie;
mod test_multipart;
mod test_request;
mod test_response;
mod test_url;
#[cfg(feature = "websocket")]
mod test_websocket;

use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::{Duration, SystemTime};

use http::{HeaderMap, Method};
use thermite_core::{InProcessServer, RequestIds, ServerError, TrustedProxies};

use crate::app::App;
use cookie_jar::CookieJar;
use test_url::{BaseUrl, TestUrl};

// redirects followed in a row by default
const DEFAULT_MAX_REDIRECTS: usize = 20;
const LARGEST_MAX_REDIRECTS: usize = 100;

pub use test_cookie::{InvalidTestCookie, TestCookie};
pub use test_multipart::TestMultipart;
pub use test_request::{TestRequest, TestRequestError};
pub use test_response::{TestResponse, TestStreamingResponse};
pub use test_url::InvalidBaseUrl;
#[cfg(feature = "websocket")]
pub use test_websocket::{TestWebSocket, TestWebSocketError, TestWebSocketRequest};

/// Sends requests to an app in process, without a socket.
///
/// The app starts in [`start`](Self::start), like entering `with TestClient(app)`, and its
/// resources stop in [`stop`](Self::stop), or at the end of [`run`](Self::run) even when the
/// test fails. A panic in a handler fails the test with its own message, unless the client
/// [catches panics](Self::catch_panics).
///
/// Requests go to `https://testserver` unless the client has [another base URL](Self::with_base_url),
/// so a cookie, `Secure` by default, comes back as it would in production. The client keeps
/// the cookies responses set and sends them back, as a browser does, and follows up to [20 redirects](Self::with_max_redirects) in a row
/// unless it [says not to](Self::follow_redirects), or a request
/// [does](TestRequest::follow_redirects).
///
/// The [request timeout](Self::with_request_timeout), the
/// [body read timeout](Self::with_body_read_timeout) and the
/// [background task timeout](Self::with_background_task_timeout) hold as on the server. Each
/// request is answered as if it came on a connection of its own, and its response's background
/// tasks run before `send` returns, so the server's background task limit never makes a
/// request wait here.
///
/// ```
/// use serde::{Deserialize, Serialize};
/// use thermite::{App, Json, Model, RouteError, StatusCode, TestClient, Value, post, routes};
///
/// #[derive(Deserialize, Serialize, Model)]
/// #[serde(deny_unknown_fields)]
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
    // kept until a request is sent, so a mistake can still be chained past, as on a request
    base_url: Result<BaseUrl, InvalidBaseUrl>,
    redirects: Redirects,
    cookies: Mutex<CookieJar>,
}

/// A count of redirects for [`TestClient::with_max_redirects`] above the largest it takes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the max_redirects of {max} is outside the range it takes, 0 to {largest}")]
#[non_exhaustive]
pub struct MaxRedirectsOutOfRange {
    /// The count as given.
    pub max: usize,
    /// The largest count the setting takes.
    pub largest: usize,
}

// how the client answers a redirect, unless a request says otherwise
#[derive(Debug, Clone, Copy)]
pub(crate) struct Redirects {
    pub(crate) follow: bool,
    pub(crate) max: usize,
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
            base_url: Ok(BaseUrl::default()),
            redirects: Redirects {
                follow: true,
                max: DEFAULT_MAX_REDIRECTS,
            },
            cookies: Mutex::default(),
        })
    }

    /// Sends requests to `url` and the paths under it.
    ///
    /// An `http` URL makes the requests plain, so a `Secure` cookie is neither kept nor sent, and
    /// an `https` one secure, as a [trusted proxy](crate::TrustedProxies) would say they are; the
    /// host is sent as the `Host` header; a path, such as `/api`, goes
    /// before each request's. A request may still name an absolute URL of its own. A URL that is
    /// not an `http` or `https` URL without a query fails every request with
    /// [`TestRequestError::BaseUrl`].
    ///
    /// ```
    /// use thermite::{App, RequestInfo, RouteError, TestClient, get, routes};
    ///
    /// #[get("/items")]
    /// async fn read_items(request: RequestInfo) -> String {
    ///     request.url()
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes(routes![read_items])
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = TestClient::start(app()?)
    ///     .await?
    ///     .with_base_url("https://example.com");
    ///
    /// let response = client.get("/items").send().await?;
    /// assert_eq!(response.text()?, "https://example.com/items");
    ///
    /// client.stop().await;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_base_url(mut self, url: impl AsRef<str>) -> Self {
        self.base_url = BaseUrl::parse(url.as_ref());
        self
    }

    /// The largest request body in bytes for a route without its own limit, as [`Server::with_body_limit`](crate::Server::with_body_limit) sets it.
    #[must_use]
    pub fn with_body_limit(mut self, bytes: usize) -> Self {
        self.server = self.server.with_body_limit(bytes);
        self
    }

    /// Whether a redirect is followed, as it is unless this says `false`, for every request that [doesn't say](TestRequest::follow_redirects) otherwise.
    ///
    /// Not followed, a request answers with the redirect itself, so a test can check where it
    /// points.
    #[must_use]
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.redirects.follow = follow;
        self
    }

    /// How many redirects in a row a request follows, 20 by default and at most 100; one more fails it with [`TestRequestError::TooManyRedirects`].
    ///
    /// Zero fails a request on its first redirect, where [not following](Self::follow_redirects)
    /// answers with the redirect itself.
    ///
    /// ```
    /// use thermite::{App, Redirect, RouteError, TestClient, TestRequestError, get, routes};
    ///
    /// #[get("/loop")]
    /// async fn endless() -> Redirect {
    ///     Redirect::to("/loop")
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes(routes![endless])
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = TestClient::start(app()?).await?.with_max_redirects(3)?;
    ///
    /// let failed = client.get("/loop").send().await;
    /// assert!(matches!(failed, Err(TestRequestError::TooManyRedirects { max: 3, .. })));
    ///
    /// client.stop().await;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`MaxRedirectsOutOfRange`] for a count above 100.
    pub fn with_max_redirects(mut self, max: usize) -> Result<Self, MaxRedirectsOutOfRange> {
        if max > LARGEST_MAX_REDIRECTS {
            return Err(MaxRedirectsOutOfRange {
                max,
                largest: LARGEST_MAX_REDIRECTS,
            });
        }
        self.redirects.max = max;
        Ok(self)
    }

    /// How long a client may take to send a request's body, 30 seconds by default, as [`Server::with_body_read_timeout`](crate::Server::with_body_read_timeout) sets it, for a route without [its own](crate::Route::body_read_timeout).
    ///
    /// A body is all there at once in a test, so the timeout only marks when the
    /// [request timeout](Self::with_request_timeout) starts for a multipart form that nothing
    /// reads. `None` turns it off.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_body_read_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.server = self.server.with_body_read_timeout(timeout)?;
        Ok(self)
    }

    /// How long a handler may take to answer, 60 seconds by default, as [`Server::with_request_timeout`](crate::Server::with_request_timeout) sets it; a slower one is answered with 503.
    ///
    /// `None` turns it off.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite::{App, RouteError, StatusCode, TestClient, get, routes};
    ///
    /// #[get("/slow")]
    /// async fn slow() -> &'static str {
    ///     tokio::time::sleep(Duration::from_secs(1)).await;
    ///     "done"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes(routes![slow])
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = TestClient::start(app()?)
    ///     .await?
    ///     .with_request_timeout(Duration::from_millis(10))?;
    ///
    /// let response = client.get("/slow").send().await?;
    /// assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    ///
    /// client.stop().await;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_request_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.server = self.server.with_request_timeout(timeout)?;
        Ok(self)
    }

    /// How long a response's background tasks may run in all, 5 minutes by default, as [`Server::with_background_task_timeout`](crate::Server::with_background_task_timeout) sets it.
    ///
    /// Past it the task running is dropped and those after it are skipped, with a warning, and
    /// `send` returns. `None` turns it off.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::TimeoutOutOfRange`] for a timeout of zero or longer than 365 days.
    pub fn with_background_task_timeout(
        mut self,
        timeout: impl Into<Option<Duration>>,
    ) -> Result<Self, ServerError> {
        self.server = self.server.with_background_task_timeout(timeout)?;
        Ok(self)
    }

    /// Sends every request as if through a proxy that strips `path`, as [`Server::with_root_path`](crate::Server::with_root_path) sets it.
    ///
    /// Requests still name the paths without the prefix.
    #[must_use]
    pub fn with_root_path(mut self, path: impl AsRef<str>) -> Self {
        self.server = self.server.with_root_path(path);
        self
    }

    /// Believes the forwarded headers of requests from `proxies`, as [`Server::with_trusted_proxies`](crate::Server::with_trusted_proxies) does; every test request comes from `127.0.0.1:50000`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::IncomingRequestIdsUntrusted`] when request IDs trust incoming IDs
    /// and `proxies` name no peer.
    pub fn with_trusted_proxies(mut self, proxies: TrustedProxies) -> Result<Self, ServerError> {
        self.server = self.server.with_trusted_proxies(proxies)?;
        Ok(self)
    }

    /// Gives every request an ID, as [`Server::with_request_ids`](crate::Server::with_request_ids) does.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::IncomingRequestIdsUntrusted`] when `ids` trust incoming IDs and
    /// the [trusted proxies](Self::with_trusted_proxies), set first, name no peer.
    pub fn with_request_ids(mut self, ids: RequestIds) -> Result<Self, ServerError> {
        self.server = self.server.with_request_ids(ids)?;
        Ok(self)
    }

    /// Answers a panic in a handler with the server's 500, instead of failing the test with it.
    #[must_use]
    pub fn catch_panics(mut self) -> Self {
        self.server = self.server.catch_panics();
        self
    }

    /// A request with `method` for `path`, which may hold a query string, such as `/items?q=foo`.
    ///
    /// The path follows the [base URL](Self::with_base_url); an absolute URL, such as
    /// `https://other.test/items`, is sent as it is.
    pub fn request(&self, method: Method, path: impl Into<String>) -> TestRequest<'_> {
        TestRequest::new(self, method, path.into())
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

    /// A WebSocket handshake for `path`, with the headers a client sends.
    #[cfg(feature = "websocket")]
    pub fn websocket(&self, path: impl Into<String>) -> TestWebSocketRequest<'_> {
        TestWebSocketRequest::new(self.request(Method::GET, path))
    }

    /// The value of the cookie `name` the client holds.
    ///
    /// Of several cookies with that name, set for different paths or domains, it is the one set last.
    #[must_use]
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.jar().get(name, SystemTime::now()).map(str::to_owned)
    }

    /// Keeps `cookie`, sent from now on with every request to its domain and path.
    ///
    /// It replaces a cookie with the same name, domain and path, whether the test or a response
    /// set it; one for another domain or path stays beside it.
    ///
    /// ```
    /// use thermite::{App, RequestInfo, RouteError, TestClient, TestCookie};
    ///
    /// async fn cookies(request: RequestInfo) -> String {
    ///     let cookies = request.headers().get("cookie");
    ///     cookies.and_then(|value| value.to_str().ok()).unwrap_or_default().to_owned()
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().get("/admin/me", cookies)?.get("/me", cookies)
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = TestClient::start(app()?).await?;
    /// client.set_cookie(TestCookie::new("session", "alice").path("/admin"))?;
    ///
    /// assert_eq!(client.get("/admin/me").send().await?.text()?, "session=alice");
    /// assert_eq!(client.get("/me").send().await?.text()?, "");
    ///
    /// client.stop().await;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidTestCookie`] when the name is not a token, the value holds a `;`, a
    /// character that isn't printable ASCII or a space at either end, or the domain or path
    /// is not one; the jar is then left as it was.
    pub fn set_cookie(&self, cookie: TestCookie) -> Result<(), InvalidTestCookie> {
        let cookie = cookie.into_checked()?;
        self.jar().set(cookie);
        Ok(())
    }

    /// Forgets every cookie the client holds.
    pub fn clear_cookies(&self) {
        self.jar().clear();
    }

    /// Runs `test` with the client, then stops the app, like a `with TestClient(app) as client:` block.
    ///
    /// The app stops even when `test` panics, as a failed assertion does, and the panic then goes
    /// on to fail the test. It answers what `test` returns.
    ///
    /// ```
    /// use std::error::Error;
    ///
    /// use thermite::{App, RouteError, StatusCode, TestClient, get, routes};
    ///
    /// #[get("/")]
    /// async fn main_page() -> &'static str {
    ///     "Hello World"
    /// }
    ///
    /// fn app() -> Result<App, RouteError> {
    ///     App::new().routes(routes![main_page])
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn Error>> {
    /// TestClient::start(app()?)
    ///     .await?
    ///     .run(async |client| -> Result<(), Box<dyn Error>> {
    ///         let response = client.get("/").send().await?;
    ///         assert_eq!(response.status(), StatusCode::OK);
    ///         Ok(())
    ///     })
    ///     .await
    /// # }
    /// ```
    pub async fn run<Output>(self, test: impl AsyncFnOnce(&Self) -> Output) -> Output {
        let outcome = {
            let mut tested = pin!(test(&self));
            poll_fn(
                |cx| match catch_unwind(AssertUnwindSafe(|| tested.as_mut().poll(cx))) {
                    Ok(poll) => poll.map(Ok),
                    Err(payload) => Poll::Ready(Err(payload)),
                },
            )
            .await
        };
        self.stop().await;
        match outcome {
            Ok(output) => output,
            Err(payload) => resume_unwind(payload),
        }
    }

    /// Stops the app's resources, like leaving `with TestClient(app)`.
    pub async fn stop(self) {
        self.server.stop().await;
    }

    fn store_cookies(&self, url: &TestUrl, headers: &HeaderMap) {
        self.jar().store(url, headers, SystemTime::now());
    }

    fn cookie_header(&self, url: &TestUrl) -> Option<String> {
        self.jar().header_for(url, SystemTime::now())
    }

    // a test that panicked while holding the lock still left a jar worth reading
    fn jar(&self) -> MutexGuard<'_, CookieJar> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
