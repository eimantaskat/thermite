//! The procedural macros of Thermite, used through the `thermite` crate, which re-exports them.

#![forbid(unsafe_code)]
#![warn(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]

mod doc_comment;
mod enumeration;
mod field_type;
mod into_response;
mod model;
mod model_attributes;
mod rename_rule;
mod rfc3339;
mod route;
mod route_arguments;
mod security_scheme;
mod serde_attributes;

use proc_macro::TokenStream;
use route::RouteKind;
use syn::{Attribute, DeriveInput, parse_macro_input};

/// Derives `Model` for a struct with named fields, so its fields are validated and documented.
///
/// Each field's type gives its schema, through `ToSchema`. An `Option` field is optional and
/// may be missing or null; `#[model(default = ...)]` gives a field a default, and
/// `#[model(default)]` the type's plain default, such as `0` or an empty string. On an `Option`
/// field, `#[model(default = 5)]` gives the value inside it a default: a missing field takes the
/// default while null stays `None`; a plain `default` or `default = None` doesn't compile, as an
/// `Option` already defaults to `None`. An `Option` is recognised by its name alone, as a macro
/// sees no types: a field whose type is an alias of one is a required field whose value may be
/// null. An `Option<Option<T>>` doesn't compile, as serde reads a missing field and null
/// alike as `None`. Serde's
/// `rename` and `rename_all` rename fields as they do for serde, and a generic struct works
/// with type parameters that implement `ToSchema`.
///
/// A `Patch<T>` field, for a partial update, may be missing, null or a `T`, and a missing field
/// reads as `Patch::Missing`. It needs `#[serde(default)]` and takes no `#[model(default)]`.
/// Like an `Option`, it is recognised by its name, so a type of your own named `Patch` is read
/// as `thermite::Patch`, and an `Option` or a `Patch` inside it doesn't compile.
///
/// With thermite's `time` feature, a field of time's `OffsetDateTime` is read and written as
/// RFC 3339 through `#[serde(with = "time::serde::rfc3339")]`, or, for an
/// `Option<OffsetDateTime>`, `#[serde(default, with = "time::serde::rfc3339::option")]`, and
/// documented as a date and time. These two are the only modules `with` may name, with or
/// without a leading `::`. Such an `Option` field needs `#[serde(default)]`, so serde alone
/// reads a missing field as `None`, and takes `#[model(default = ...)]` like any other
/// `Option`. `#[serde(default)]` is refused on every other field but a `Patch`. Without the
/// attribute an `OffsetDateTime` field doesn't compile, as time's own format is not RFC 3339,
/// and without the feature neither does the attribute. Like an `Option`, an `OffsetDateTime` is
/// recognised by its name, so a type of your own named `OffsetDateTime` is refused too.
///
/// A struct read from a body, a form or a query says what happens to a key none of its fields
/// has. With serde's `#[serde(deny_unknown_fields)]` each such key fails with
/// `extra_forbidden`, and serde refuses it too, so a JSON body is still read by serde without
/// validation when it has no constraints. With `#[model(unknown_fields = "ignore")]` such keys
/// are dropped. A
/// struct that says neither is one only sent, or read from a path, headers or cookies, which
/// never refuse such keys: reading it from a body, a form or a query, even inside another
/// model, makes adding the route fail, so dropping a client's misspelt field is always a choice
/// written down.
///
/// `#[model(...)]` also takes constraints: `gt`, `ge`, `lt`, `le` and
/// `multiple_of` for numbers, `min_length` and `max_length` for strings, lists, sets and maps,
/// and `pattern` for strings, which needs thermite's `regex` feature. On an `Option` or a
/// `Patch` field they apply to the value inside it. A constraint on a type it does not apply to fails when the
/// route is added.
///
/// `#[model(password)]` marks a string field as a password: the docs show it with
/// `"format": "password"`, so Swagger UI hides what is typed, and a 422 echoes it as
/// `"**********"`. On a field whose type is not a string it fails when the route is added.
///
/// On an enum of unit variants it implements `ToSchema` instead, as a string enum: a value
/// must be one of the variants' names, renamed by
/// serde's `rename` and `rename_all` as serde reads them, and the docs list the names under the
/// enum's own.
///
/// ```
/// use serde::Deserialize;
/// use thermite::{Json, Model, post};
///
/// #[derive(Deserialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct Item {
///     #[model(min_length = 1, max_length = 50)]
///     name: String,
///     description: Option<String>,
///     #[model(gt = 0.0)]
///     price: f64,
///     #[model(default = 1, ge = 1)]
///     quantity: i64,
///     #[model(default)]
///     tags: Vec<String>,
/// }
///
/// #[post("/items")]
/// async fn create_item(Json(item): Json<Item>) -> String {
///     format!("{} x {}", item.quantity, item.name)
/// }
///
/// #[derive(Deserialize, Model)]
/// #[serde(rename_all = "lowercase")]
/// enum Size {
///     Small,
///     Large,
/// }
/// ```
#[proc_macro_derive(Model, attributes(model))]
pub fn derive_model(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    model::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `IntoResponse` for an error type, answering `{"detail": ...}` with the status each variant names, and listing those statuses in the docs.
///
/// Each variant of an enum, or a struct itself, takes `#[response(status = 404)]`, a status
/// from 400 to 599, and may take `description = "..."` for the docs, which otherwise show the
/// status's reason phrase, such as `Not Found`. The body's `detail` is the error's `Display`
/// text for a status below 500; for a server error it is only the status's reason phrase, or
/// `Internal Server Error` for a status without one, since the message of a failure on the
/// server's side may hold what the client shouldn't see. The type must be an error that can cross threads (`std::error::Error + Send + Sync +
/// 'static`): the response carries it, so an exception handler for the type can replace the
/// answer. Such a handler leaves the docs as they are.
///
/// A handler returns the type itself, as in `Result<T, ItemError>`, for the docs to list its
/// statuses: turned into `thermite::Error` by `?`, it answers 500, since that conversion takes
/// any error and knows no status.
///
/// ```
/// use thermite::{IntoResponse, Path, get};
/// # use serde::Deserialize;
/// # use thermite::Model;
/// #
/// # #[derive(Deserialize, Model)]
/// # #[model(unknown_fields = "ignore")]
/// # struct ItemPath {
/// #     item_id: String,
/// # }
///
/// #[derive(Debug, thiserror::Error, IntoResponse)]
/// enum ItemError {
///     #[error("Item not found")]
///     #[response(status = 404)]
///     NotFound,
///     #[error("{0} is taken")]
///     #[response(status = 409, description = "Name taken")]
///     Taken(String),
/// }
///
/// #[get("/items/{item_id}")]
/// async fn read_item(Path(path): Path<ItemPath>) -> Result<String, ItemError> {
///     match path.item_id.as_str() {
///         "foo" => Ok("The Foo Wrestlers".to_owned()),
///         "bar" => Err(ItemError::Taken(path.item_id)),
///         _ => Err(ItemError::NotFound),
///     }
/// }
/// ```
#[proc_macro_derive(IntoResponse, attributes(response))]
pub fn derive_into_response(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    into_response::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

macro_rules! method_attributes {
    ($($name:ident $method:ident),*) => {$(
        #[doc = concat!("Makes an async fn the handler of a `", stringify!($method), "` route at the path given.")]
        #[doc = ""]
        #[doc = "The function's arguments are extractors and its output a response; the path's"]
        #[doc = "`{name}` segments are path parameters. The function's name gives the route's"]
        #[doc = "summary and operation id in the docs, and [`routes!`](../thermite/macro.routes.html)"]
        #[doc = "collects it into an app or router."]
        #[doc = ""]
        #[doc = "After the path, `status = 201` (or a `StatusCode`) sends the data the handler returns"]
        #[doc = "with that status and lists it there in the docs, as"]
        #[doc = "[`Handler::status`](../thermite/trait.Handler.html#method.status) does."]
        #[doc = "`responses(404 = \"Item not found\", 409 = (\"Taken\", Conflict))` lists more responses in"]
        #[doc = "the docs, each a status and a description, with a body type in parentheses."]
        #[doc = "`dependencies(VerifiedKey)` runs each dependency listed before the"]
        #[doc = "handler's arguments, its value unused, as"]
        #[doc = "[`Handler::dependency`](../thermite/trait.Handler.html#method.dependency) does."]
        #[doc = "`scopes(\"me\", \"items\")` requires OAuth2 scopes, which the docs list and"]
        #[doc = "[`SecurityScopes`](../thermite/struct.SecurityScopes.html) reads, as"]
        #[doc = "[`Handler::scopes`](../thermite/trait.Handler.html#method.scopes) does."]
        #[doc = "`body_limit = 10 * 1024 * 1024` sets the route's largest body in bytes, in place of its"]
        #[doc = "router's or the server's, `body_read_timeout = Duration::from_secs(600)` how long its"]
        #[doc = "body may take to arrive, in place of its router's or the server's, and"]
        #[doc = "`input_limits = InputLimits::default()...` its query and form limits, in place of its"]
        #[doc = "router's or the app's, as"]
        #[doc = "[`Route::body_limit`](../thermite/struct.Route.html#method.body_limit),"]
        #[doc = "[`Route::body_read_timeout`](../thermite/struct.Route.html#method.body_read_timeout)"]
        #[doc = "and [`Route::input_limits`](../thermite/struct.Route.html#method.input_limits) do."]
        #[doc = ""]
        #[doc = "The docs also show the function's doc comment as the route's description, and mark"]
        #[doc = "the route deprecated when the function is `#[deprecated]`."]
        #[doc = "`tags(\"items\")`, `summary = \"...\"`, `description = \"...\"` (in place of the doc"]
        #[doc = "comment), `response_description = \"...\"`, `operation_id = \"...\"` and"]
        #[doc = "`include_in_schema = false` set the rest of what the docs show of the route, as"]
        #[doc = "the methods of [`Route`](../thermite/struct.Route.html#method.tag) do."]
        #[doc = ""]
        #[doc = "```"]
        #[doc = concat!("use thermite::{App, RouteError, ", stringify!($name), ", routes};")]
        #[doc = ""]
        #[doc = concat!("#[", stringify!($name), "(\"/items\")]")]
        #[doc = "async fn items() -> &'static str {"]
        #[doc = "    \"the items\""]
        #[doc = "}"]
        #[doc = ""]
        #[doc = "fn app() -> Result<App, RouteError> {"]
        #[doc = "    App::new().routes(routes![items])"]
        #[doc = "}"]
        #[doc = "# assert!(app().is_ok());"]
        #[doc = "```"]
        #[proc_macro_attribute]
        pub fn $name(path: TokenStream, function: TokenStream) -> TokenStream {
            route::expand(RouteKind::Method(stringify!($method)), path.into(), function.into())
                .unwrap_or_else(syn::Error::into_compile_error)
                .into()
        }
    )*};
}

/// Derives `SecurityScheme` and `FromRequest` for a newtype holding the credentials of the scheme named in `#[security(...)]`.
///
/// The scheme decides what the newtype holds:
///
/// - `api_key, header = "x-key"`, or `query = ...` or `cookie = ...`: the key, a `String`
/// - `http_basic`: `HttpBasicCredentials`; `realm = "..."` names the realm in the 401
/// - `http_bearer`: `HttpAuthorizationCredentials`; `bearer_format = "JWT"` tells the docs what the token is
/// - `oauth2_password, token_url = "token"`: the bearer token, a `String`
/// - `oauth2_authorization_code, authorization_url = "...", token_url = "..."`: the bearer token, a `String`
/// - `open_id_connect, open_id_connect_url = "..."`: the whole `Authorization` header, a `String`, for the app to check
///
/// Both OAuth2 schemes also take `refresh_url = "..."` and the scopes a client can ask for,
/// `scopes("items" = "Read items.", ...)`, which the docs' Authorize button offers.
/// `scheme_name = "..."` and `description = "..."` change how the docs list it. A handler
/// taking the newtype answers 401 without credentials; one taking `Option` of it gets `None`.
///
/// ```
/// use thermite::{SecurityScheme, get};
///
/// #[derive(SecurityScheme)]
/// #[security(oauth2_password, token_url = "token")]
/// struct Token(String);
///
/// #[get("/users/me")]
/// async fn read_me(Token(token): Token) -> String {
///     format!("the user of {token}")
/// }
/// ```
#[proc_macro_derive(SecurityScheme, attributes(security))]
pub fn derive_security_scheme(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    security_scheme::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

// no `trace`, which would clash with `tracing::trace!` where both are imported; a TRACE route is added with `Route::new`
method_attributes!(get GET, post POST, put PUT, patch PATCH, delete DELETE, head HEAD,
    options OPTIONS);

/// Makes an async fn the handler of a WebSocket route at the path given.
///
/// The function takes a `WebSocket` first, then extractors read from the handshake, and
/// returns `()`, `Result<(), WebSocketDisconnect>` or `Result<(), WebSocketException>`. After
/// the path, the attribute takes only `dependencies(...)`, `scopes(...)` and
/// `input_limits = ...`, as the method attributes do,
/// and `websocket_limits = ...` and `websocket_origins = ...`, since a WebSocket answers no
/// status of its own, reads no body and is not in the docs.
/// `websocket_limits = WebSocketLimits::default()...` sets its message size, pings and idle
/// timeout, in place of its router's or the app's, as
/// [`Route::websocket_limits`](../thermite/struct.Route.html#method.websocket_limits) does, and
/// `websocket_origins = ...` the pages a browser may open it from, as
/// [`Route::websocket_origins`](../thermite/struct.Route.html#method.websocket_origins) does,
/// taking `WebSocketOrigins::listed([...])` as it is, since an origin that is not one makes
/// adding the route fail.
///
/// ```
/// use thermite::{WebSocket, WebSocketDisconnect, websocket};
///
/// #[websocket("/ws")]
/// async fn echo(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
///     let mut connection = socket.accept().await?;
///     loop {
///         let text = connection.receive_text().await?;
///         connection.send_text(text).await?;
///     }
/// }
/// ```
#[proc_macro_attribute]
pub fn websocket(path: TokenStream, function: TokenStream) -> TokenStream {
    route::expand(RouteKind::WebSocket, path.into(), function.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn attributes_named<'input>(
    attributes: &'input [Attribute],
    name: &'input str,
) -> impl Iterator<Item = &'input Attribute> {
    attributes
        .iter()
        .filter(move |attribute| attribute.path().is_ident(name))
}
