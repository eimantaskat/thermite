//! A web framework for typed, self-documenting APIs in Rust.
//!
//! Handlers are async functions whose arguments say what they read from a request, such as
//! [`Path`], [`Query`] and [`Json`], and whose output says what they answer. From those types
//! Thermite validates every request, answering a 422 that lists each problem when it does not match, and, with
//! the `openapi` feature, writes the app's OpenAPI document and Swagger UI docs.
//!
//! ```no_run
//! use serde::Serialize;
//! use thermite::{App, Json, Model, Server, get, routes};
//!
//! #[derive(Serialize, Model)]
//! #[model(unknown_fields = "ignore")]
//! struct Message {
//!     message: String,
//! }
//!
//! #[get("/")]
//! async fn root() -> Json<Message> {
//!     Json(Message {
//!         message: "Hello World".to_owned(),
//!     })
//! }
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let app = App::new().routes(routes![root])?;
//!     Server::bind("127.0.0.1:8000").await?.serve(app).await?;
//!     Ok(())
//! }
//! ```
//!
//! The [user guide](https://eimantaskat.github.io/thermite/) walks through building an app, from first steps to deployment.
//!
//! # Features
//!
//! Only `server` is on by default; the others are off, so an app builds only the parts it uses.
//!
//! - `chrono`: models can hold chrono's `NaiveDate`, `NaiveTime`, `NaiveDateTime` and
//!   `DateTime`, read as RFC 3339 writes dates and times, up to microseconds
//! - `gzip`: `GZipMiddleware`
//! - `multipart`: forms sent as `multipart/form-data`, and `UploadFile` fields in them; without
//!   it a `Form` reads only an urlencoded body, and adding a route whose form takes a file fails
//! - `docs-ui`: the Swagger UI and ReDoc pages, built in with their files, served where
//!   `DocsPaths` names them; turns on `openapi`
//! - `openapi`: the OpenAPI document, served once `App::docs` is given its path, and the app's
//!   settings for it, such as `App::title`; routes keep their summaries, tags and descriptions
//!   without it, which only the document shows
//! - `rate-limit`: `RateLimit`, counting each client's requests in memory, added as
//!   middleware or given to a route or router, answering 429 with `Retry-After` past the limit,
//!   or checked and charged from a handler by a key of its own
//! - `regex`: a field's `pattern`, as `#[model(pattern = "^[a-z]+$")]` or [`Schema::pattern`];
//!   without it the derive refuses one and adding a route with one fails. [`Schema::exact`]
//!   needs no feature
//! - `server`: the server and all an app runs on it: routing, extractors, responses,
//!   middleware. Without it only models build: `#[derive(Model)]`, [`Model`], [`ToSchema`],
//!   [`Patch`] and the schema types, with no HTTP or async dependencies, for a crate of models
//!   shared between a server and its clients. Every other feature but `chrono`, `regex`, `time`
//!   and `uuid` turns it on
//! - `static-files`: `StaticFiles`, served with `App::mount` and `Router::mount`
//! - `test-client`: `TestClient` and its types, which send requests to an app without a
//!   socket; turned on under `[dev-dependencies]`, so it is built for the tests and not into the app
//! - `time`: models can hold the time crate's `Date`, and an `OffsetDateTime` read and written
//!   as RFC 3339 with `#[serde(with = "time::serde::rfc3339")]`; turns on time's
//!   `serde-human-readable` feature, which changes how every time type in the app, not only
//!   those in models, is written in JSON and other text formats: a `Date` as `YYYY-MM-DD` rather
//!   than a pair of numbers, and likewise each other type as text
//! - `uuid`: models can hold a `Uuid`
//! - `websocket`: WebSocket routes, `#[websocket]`, their limits and origins, and, with
//!   `test-client`, `TestClient::websocket`; without it a handshake answers 403, or 400 or 426
//!   when malformed

#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// nearly every item needs `server`, which is on by default, so the reference marks only the other features
#![cfg_attr(docsrs, doc(auto_cfg(hide(feature, values("server")))))]
#![warn(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]
// the docs of models link to the server's items, which docs.rs always builds
#![cfg_attr(not(feature = "server"), allow(rustdoc::broken_intra_doc_links))]

#[cfg(feature = "server")]
mod app;
#[cfg(feature = "server")]
mod arity;
#[cfg(feature = "server")]
mod background;
#[cfg(feature = "server")]
mod dependency;
#[cfg(feature = "server")]
mod error;
#[cfg(feature = "server")]
mod exception;
#[cfg(feature = "server")]
pub mod exception_handlers;
#[cfg(feature = "server")]
mod extension;
#[cfg(feature = "server")]
mod extract;
#[cfg(feature = "server")]
mod form;
#[cfg(feature = "server")]
mod handler;
#[cfg(feature = "server")]
mod json;
#[cfg(feature = "server")]
mod lifespan;
#[cfg(feature = "server")]
mod method_routes;
mod model;
mod patch;
#[cfg(feature = "server")]
mod rejection;
#[cfg(feature = "server")]
mod request_info;
#[cfg(feature = "server")]
mod requirements;
#[cfg(feature = "server")]
mod resource;
#[cfg(feature = "server")]
mod response;
#[cfg(feature = "server")]
mod response_parts;
#[cfg(feature = "server")]
mod route;
#[cfg(feature = "server")]
mod router;
#[cfg(feature = "server")]
mod security;
#[cfg(feature = "server")]
mod sse;
#[cfg(feature = "server")]
mod state;
#[cfg(feature = "server")]
mod streaming;
#[cfg(feature = "test-client")]
mod test_client;
#[cfg(feature = "server")]
mod type_map;
#[cfg(feature = "multipart")]
mod upload;
#[cfg(feature = "websocket")]
mod websocket;

#[cfg(feature = "server")]
pub use app::App;
#[cfg(feature = "server")]
pub use bytes::{self, Bytes};
#[cfg(feature = "server")]
pub use dependency::{Closes, Dependency, Depends, Outcome, Resolves};
#[cfg(feature = "server")]
pub use error::Error;
#[cfg(feature = "server")]
pub use exception::ExceptionHandler;
#[cfg(feature = "server")]
pub use extension::Extension;
#[cfg(feature = "server")]
pub use extract::{Cookie, FromRequest, Header, OptionalFromRequest, Path, Query};
#[cfg(feature = "server")]
pub use form::Form;
#[cfg(feature = "server")]
pub use handler::{Handler, WithDependency, WithResponse, WithScopes, WithStatus};
#[cfg(feature = "server")]
pub use http::{self, Method, StatusCode};
#[cfg(feature = "server")]
pub use json::Json;
#[cfg(feature = "server")]
pub use lifespan::StartupError;
pub use model::{DefaultValue, Model, ToSchema};
pub use patch::Patch;
#[cfg(feature = "server")]
pub use rejection::ModelMismatch;
#[cfg(feature = "server")]
pub use request_info::RequestInfo;
#[cfg(feature = "server")]
pub use requirements::Requirements;
#[cfg(feature = "server")]
pub use resource::Resource;
#[cfg(feature = "server")]
pub use response::{Html, IntoResponse, PlainText};
#[cfg(feature = "server")]
pub use response_parts::{InvalidHeader, ResponseParts};
#[cfg(feature = "server")]
pub use route::Route;
#[cfg(feature = "server")]
pub use router::Router;
#[cfg(feature = "server")]
pub use security::{
    NotAuthenticated, OAuth2PasswordRequestForm, OAuth2PasswordRequestFormStrict, SecurityScheme,
    SecurityScopes,
};
#[cfg(feature = "server")]
pub use sse::{EventError, EventSourceResponse, ServerSentEvent};
#[cfg(feature = "server")]
pub use state::State;
#[cfg(feature = "server")]
pub use streaming::StreamingResponse;
#[cfg(feature = "test-client")]
pub use test_client::{
    InvalidBaseUrl, InvalidTestCookie, MaxRedirectsOutOfRange, TestClient, TestCookie,
    TestMultipart, TestRequest, TestRequestError, TestResponse, TestStreamingResponse,
};
#[cfg(all(feature = "test-client", feature = "websocket"))]
pub use test_client::{TestWebSocket, TestWebSocketError, TestWebSocketRequest};
#[cfg(feature = "gzip")]
pub use thermite_core::GZipMiddleware;
#[cfg(feature = "static-files")]
pub use thermite_core::StaticFiles;
#[cfg(feature = "multipart")]
pub use thermite_core::UploadReader;
#[cfg(feature = "server")]
pub use thermite_core::{
    ApiKeyLocation, Arguments, BackgroundTasks, BackgroundTasksFinished, Body, BodyError, BoxError,
    ContentSecurityPolicy, CorsMiddleware, CorsMiddlewareBuilder, FileError, FileResponse,
    FrameOptions, Hsts, HttpAuthorizationCredentials, HttpBasicCredentials, HttpError,
    HttpsRedirectMiddleware, InputLimits, InvalidContentSecurityPolicy, InvalidCookie, InvalidCors,
    InvalidCredentials, InvalidHostPattern, InvalidHsts, InvalidProxy, Middleware, Next, NotLocal,
    OAuth2Flow, Parameter, ParameterLocation, Redirect, ReferrerPolicy, Request, RequestBodyError,
    RequestId, RequestIds, RequestValidationError, Response, ResponseDescription, RouteDescription,
    RouteError, SameSite, SchemaLocation, SecurityHeadersMiddleware, SecuritySchemeDescription,
    Server, ServerError, ServerSetting, SetCookie, TrustedHostMiddleware, TrustedProxies,
    UrlForError, read_api_key, read_authorization, read_basic_credentials, read_bearer_credentials,
    read_bearer_token, read_whole_body,
};
#[cfg(feature = "openapi")]
pub use thermite_core::{
    ApiServer, Contact, DocsPaths, ExternalDocs, License, OpenApiError, Tag, UrlProblem,
};
#[cfg(feature = "rate-limit")]
pub use thermite_core::{
    Charge, InvalidRateLimit, RateLimit, RateLimitBuilder, RateLimitKey, RateLimited,
};
#[cfg(feature = "websocket")]
pub use thermite_core::{
    CloseCode, IntoWebSocketOrigins, InvalidAcceptHeader, InvalidOrigin, Message, WebSocketAccept,
    WebSocketDisconnect, WebSocketException, WebSocketLimits, WebSocketOrigins, WebSocketReceiver,
    WebSocketSender, WebSocketSetting,
};
pub use thermite_core::{Field, Limit, Schema, SchemaProblem, UnknownFields, Value};
pub use thermite_macros::Model;
#[cfg(feature = "websocket")]
pub use thermite_macros::websocket;
#[cfg(feature = "server")]
pub use thermite_macros::{
    IntoResponse, SecurityScheme, delete, get, head, options, patch, post, put,
};
#[cfg(feature = "multipart")]
pub use upload::UploadFile;
#[cfg(feature = "websocket")]
pub use websocket::{WebSocket, WebSocketConnection, WebSocketHandler, WebSocketOutput};
