use std::convert::Infallible;
use std::fmt::Display;
use std::future::{Future, ready};
use std::net::SocketAddr;

use http::{HeaderMap, Method, Uri};
use thermite_core::{
    Arguments, Request, RouteUrls, UrlForError, base_url, client_address, request_url, root_path,
    scheme,
};

use crate::extract::FromRequest;
use crate::requirements::Requirements;

/// What a handler knows of its request beside its parameters, like taking FastAPI's `request: Request`.
///
/// It holds the method, URL, headers and extensions, not the body, which the handler reads with
/// [`Json`](crate::Json) or [`Form`](crate::Form). An [exception handler](crate::App::exception_handler)
/// gets one too. The example tests it with a `TestClient`, from the `test-client` feature.
///
/// The table [`url_for`](Self::url_for) reads goes to the requests of the routes that take a
/// `RequestInfo`, which the app learns from each extractor's [`require`](FromRequest::require),
/// and to the copy an exception handler gets; middleware doesn't get it. An extractor of your own
/// that makes a `RequestInfo` inside its `from_request` forwards to it, as
/// `<RequestInfo as FromRequest>::require(requirements)`; otherwise `url_for` on that
/// `RequestInfo` returns [`UrlForError::NoRouteTable`], whatever the other routes read.
///
/// ```
/// use serde::Deserialize;
/// use thermite::{App, Error, Model, Path, RequestInfo, TestClient, get, routes};
///
/// #[derive(Deserialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct ItemPath {
///     item_id: String,
/// }
///
/// #[get("/items/{item_id}")]
/// async fn read_item(Path(item): Path<ItemPath>, request: RequestInfo) -> Result<String, Error> {
///     let client = request.client().map(|client| client.ip().to_string());
///     let url = request.url_for("read_item", [("item_id", &item.item_id)])?;
///     Ok(format!("{url} for {}", client.unwrap_or_default()))
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let client = TestClient::start(App::new().routes(routes![read_item])?).await?;
/// let response = client.get("/items/5").send().await?;
/// assert_eq!(response.text()?, "https://testserver/items/5 for 127.0.0.1");
/// client.stop().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct RequestInfo(http::Request<()>);

impl RequestInfo {
    pub(crate) fn new(request: &Request) -> Self {
        let mut head = http::Request::new(());
        *head.method_mut() = request.method().clone();
        *head.uri_mut() = request.uri().clone();
        *head.version_mut() = request.version();
        *head.headers_mut() = request.headers().clone();
        *head.extensions_mut() = request.extensions().clone();
        Self(head)
    }

    // an exception handler's copy gets the table, which the request itself only has when its route reads it
    pub(crate) fn with_route_urls(mut self, urls: Option<&RouteUrls>) -> Self {
        if let Some(urls) = urls {
            self.0.extensions_mut().insert(urls.clone());
        }
        self
    }

    // the head as a request without its body, which a file sent from an exception handler reads
    pub(crate) fn as_request(&self) -> &http::Request<()> {
        &self.0
    }

    /// The request's method.
    #[must_use]
    pub fn method(&self) -> &Method {
        self.0.method()
    }

    /// The request's URI as sent: its path and query, like Starlette's `request.url` without the scheme and host.
    #[must_use]
    pub fn uri(&self) -> &Uri {
        self.0.uri()
    }

    /// The request's headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        self.0.headers()
    }

    /// The whole URL of the request, like Starlette's `request.url`: the [`base_url`](Self::base_url), then the path and query.
    #[must_use]
    pub fn url(&self) -> String {
        request_url(&self.0)
    }

    /// The scheme the client used: `http` or `https`, or `ws` or `wss` for a WebSocket handshake, like Starlette's `request.url.scheme`.
    ///
    /// It is `https` only when a [trusted proxy](crate::TrustedProxies) says so, or in a test
    /// when the `TestClient` sends the request to an `https` URL.
    #[must_use]
    pub fn scheme(&self) -> &'static str {
        scheme(&self.0)
    }

    /// The prefix the proxy in front strips, like Starlette's `request.scope["root_path"]`: empty, or the path [`Server::with_root_path`](crate::Server::with_root_path) sets.
    #[must_use]
    pub fn root_path(&self) -> &str {
        root_path(&self.0)
    }

    /// The address of the client, like Starlette's `request.client`.
    ///
    /// A `TestClient` reports `127.0.0.1:50000`, and behind a [trusted proxy](crate::TrustedProxies)
    /// it is the address the proxy names. `None` when no server received the request, and for
    /// a request through a Unix socket, whose peer has no address, unless a proxy trusted there
    /// names the client.
    #[must_use]
    pub fn client(&self) -> Option<SocketAddr> {
        client_address(&self.0)
    }

    /// A value of type `T` a middleware put in the request's extensions, like reading FastAPI's `request.state`.
    ///
    /// [`Extension<T>`](crate::Extension) takes one as an argument instead.
    #[must_use]
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.0.extensions().get::<T>()
    }

    /// The URL the app is served at, like Starlette's `request.base_url`: the scheme, the `Host` header and the root path, ending with `/`.
    #[must_use]
    pub fn base_url(&self) -> String {
        base_url(&self.0)
    }

    /// The absolute URL of the route named `name`, its `{parameters}` filled from `parameters`, like Starlette's `request.url_for`.
    ///
    /// A route made by an attribute is named after its handler. Each value is percent-encoded.
    ///
    /// # Errors
    ///
    /// Returns a [`UrlForError`] when no route has that name and exactly those parameters, or a
    /// value is empty, `.`, `..` or holds a `/`. Returned from a handler with `?`, it answers 500, as
    /// Starlette's `NoMatchFound` does. [`UrlForError::NoRouteTable`] says the request was given
    /// no route table: it did not come through a started app, or an extractor built the
    /// `RequestInfo` without forwarding its [`require`](FromRequest::require), as the type's own
    /// docs describe.
    pub fn url_for<'parameter, Value: Display>(
        &self,
        name: &str,
        parameters: impl IntoIterator<Item = (&'parameter str, Value)>,
    ) -> Result<String, UrlForError> {
        self.urls(name)?.url_for(&self.0, name, parameters)
    }

    /// The path of the route named `name`, like Starlette's `url_path_for`: [`url_for`](Self::url_for) without the base URL.
    ///
    /// # Errors
    ///
    /// Returns the [`UrlForError`] of [`url_for`](Self::url_for).
    pub fn url_path_for<'parameter, Value: Display>(
        &self,
        name: &str,
        parameters: impl IntoIterator<Item = (&'parameter str, Value)>,
    ) -> Result<String, UrlForError> {
        self.urls(name)?.path_for(name, parameters)
    }

    fn urls(&self, name: &str) -> Result<&RouteUrls, UrlForError> {
        self.extension::<RouteUrls>()
            .ok_or_else(|| UrlForError::NoRouteTable {
                name: name.to_owned(),
                reason: NO_ROUTE_TABLE,
            })
    }
}

const NO_ROUTE_TABLE: &str = "either it did not come through a started app, or an extractor that makes a `RequestInfo` in its own `from_request` does not call `RequestInfo::require` from its `require`";

impl FromRequest for RequestInfo {
    type Rejection = Infallible;

    fn require(requirements: &mut Requirements) {
        requirements.read_request_info();
    }

    fn from_request(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        ready(Ok(Self::new(request)))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_request_without_the_route_table_says_why_no_url_is_built() {
        let request = RequestInfo::new(&Request::default());

        let error = request.url_path_for("root", [("a", 1)]).unwrap_err();

        assert_eq!(
            error,
            UrlForError::NoRouteTable {
                name: "root".to_owned(),
                reason: NO_ROUTE_TABLE
            }
        );
        assert!(error.to_string().contains("`RequestInfo::require`"));
        assert_eq!(request.url_for("root", [("a", 1)]), Err(error));
        assert_eq!(request.client(), None);
        assert_eq!(request.base_url(), "http://localhost/");
        assert_eq!(request.url(), "http://localhost/");
        assert_eq!((request.scheme(), request.root_path()), ("http", ""));
    }
}
