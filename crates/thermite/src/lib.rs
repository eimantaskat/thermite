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
//! All are off by default, so an app builds only the parts it uses.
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
//! - `regex`: a field's `pattern`, as `#[model(pattern = "^[a-z]+$")]` or [`Schema::pattern`];
//!   without it the derive refuses one and adding a route with one fails. [`Schema::exact`]
//!   needs no feature
//! - `static-files`: `StaticFiles`, served with `App::mount` and `Router::mount`
//! - `test-client`: `TestClient` and its types, which send requests to an app without a
//!   socket; turned on under `[dev-dependencies]`, so it is built for the tests and not into the app
//! - `uuid`: models can hold a `Uuid`
//! - `websocket`: WebSocket routes, `#[websocket]`, their limits and origins, and, with
//!   `test-client`, `TestClient::websocket`; without it a handshake answers 403, or 400 or 426
//!   when malformed

#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]

mod app;
mod arity;
mod background;
mod dependency;
mod error;
mod exception;
pub mod exception_handlers;
mod extension;
mod extract;
mod form;
mod handler;
mod json;
mod lifespan;
mod method_routes;
mod model;
mod patch;
mod rejection;
mod request_info;
mod requirements;
mod resource;
mod response;
mod response_parts;
mod route;
mod router;
mod security;
mod sse;
mod state;
mod streaming;
#[cfg(feature = "test-client")]
mod test_client;
mod type_map;
#[cfg(feature = "multipart")]
mod upload;
#[cfg(feature = "websocket")]
mod websocket;

pub use app::App;
pub use bytes::{self, Bytes};
pub use dependency::{Closes, Dependency, Depends, Outcome, Resolves};
pub use error::Error;
pub use exception::ExceptionHandler;
pub use extension::Extension;
pub use extract::{Cookie, FromRequest, Header, OptionalFromRequest, Path, Query};
pub use form::Form;
pub use handler::{Handler, WithDependency, WithResponse, WithScopes, WithStatus};
pub use http::{self, Method, StatusCode};
pub use json::Json;
pub use lifespan::StartupError;
pub use model::{DefaultValue, Model, ToSchema};
pub use patch::Patch;
pub use rejection::ModelMismatch;
pub use request_info::RequestInfo;
pub use requirements::Requirements;
pub use resource::Resource;
pub use response::{Html, IntoResponse, PlainText};
pub use response_parts::{InvalidHeader, ResponseParts};
pub use route::Route;
pub use router::Router;
pub use security::{
    NotAuthenticated, OAuth2PasswordRequestForm, OAuth2PasswordRequestFormStrict, SecurityScheme,
    SecurityScopes,
};
pub use sse::{EventError, EventSourceResponse, ServerSentEvent};
pub use state::State;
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
pub use thermite_core::{
    ApiKeyLocation, Arguments, BackgroundTasks, BackgroundTasksFinished, Body, BodyError, BoxError,
    ContentSecurityPolicy, CorsMiddleware, CorsMiddlewareBuilder, Field, FileError, FileResponse,
    FrameOptions, Hsts, HttpAuthorizationCredentials, HttpBasicCredentials, HttpError,
    HttpsRedirectMiddleware, InputLimits, InvalidContentSecurityPolicy, InvalidCookie, InvalidCors,
    InvalidCredentials, InvalidHostPattern, InvalidHsts, InvalidProxy, Limit, Middleware, Next,
    NotLocal, OAuth2Flow, Parameter, ParameterLocation, Redirect, ReferrerPolicy, Request,
    RequestBodyError, RequestValidationError, Response, ResponseDescription, RouteDescription,
    RouteError, SameSite, Schema, SchemaLocation, SchemaProblem, SecurityHeadersMiddleware,
    SecuritySchemeDescription, Server, ServerError, ServerSetting, SetCookie,
    TrustedHostMiddleware, TrustedProxies, UnknownFields, UrlForError, Value, read_api_key,
    read_authorization, read_basic_credentials, read_bearer_credentials, read_bearer_token,
    read_whole_body,
};
#[cfg(feature = "openapi")]
pub use thermite_core::{
    ApiServer, Contact, DocsPaths, ExternalDocs, License, OpenApiError, Tag, UrlProblem,
};
#[cfg(feature = "websocket")]
pub use thermite_core::{
    CloseCode, IntoWebSocketOrigins, InvalidAcceptHeader, InvalidOrigin, Message, WebSocketAccept,
    WebSocketDisconnect, WebSocketException, WebSocketLimits, WebSocketOrigins, WebSocketReceiver,
    WebSocketSender, WebSocketSetting,
};
#[cfg(feature = "websocket")]
pub use thermite_macros::websocket;
pub use thermite_macros::{
    IntoResponse, Model, SecurityScheme, delete, get, head, options, patch, post, put,
};
#[cfg(feature = "multipart")]
pub use upload::UploadFile;
#[cfg(feature = "websocket")]
pub use websocket::{WebSocket, WebSocketConnection, WebSocketHandler, WebSocketOutput};
