//! The runtime of Thermite, driven by data: the server, routing, validation, errors and OpenAPI.
//!
//! Routes are described as data, with [`RouteDescription`], so the core validates requests
//! and, with the `openapi` feature, writes the OpenAPI document without knowing a handler's
//! argument types. Apps are usually built with the `thermite` crate, which re-exports what they
//! need from here.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]

mod arguments;
mod background;
mod body;
mod connection;
mod decoder;
mod description;
// a way in for the fuzz targets, present only in test builds and where cargo-fuzz sets `--cfg fuzzing`
#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzzing;
mod handler;
mod handshake;
mod http_error;
mod middleware;
#[cfg(feature = "openapi")]
mod openapi;
mod parse;
mod request_body;
mod response;
mod route_error;
mod router;
mod schema;
mod security;
mod server;
mod shutdown;
mod static_files;
mod timeout_range;
mod upload;
mod validation;
#[cfg(feature = "websocket")]
mod websocket;

pub use arguments::Arguments;
pub use background::{
    BackgroundTasks, BackgroundTasksFinished, attach_background_tasks, attach_final_task,
    attach_request_background_tasks, request_background_tasks,
};
pub use body::{Body, BodyError, BoxError};
pub use connection::{
    InvalidProxy, TrustedProxies, base_url, client_address, request_url, root_path, scheme,
};
pub use decoder::{BodyDecoder, deserialize_checked};
pub use description::{Parameter, ParameterLocation, ResponseDescription, RouteDescription};
pub use handler::{Request, RequestHandler, Response, RouteHandler};
pub use http_error::HttpError;
#[cfg(feature = "gzip")]
pub use middleware::GZipMiddleware;
pub use middleware::{
    ContentSecurityPolicy, CorsMiddleware, CorsMiddlewareBuilder, FrameOptions, Hsts,
    HttpsRedirectMiddleware, InvalidContentSecurityPolicy, InvalidCors, InvalidHostPattern,
    InvalidHsts, Middleware, MiddlewareStack, Next, Pipeline, ReferrerPolicy, RequestBodyError,
    SecurityHeadersMiddleware, TrustedHostMiddleware, read_whole_body,
};
#[cfg(feature = "openapi")]
pub use openapi::{
    ApiServer, Contact, DocsPages, DocsPaths, ExternalDocs, License, OpenApi, OpenApiError, Tag,
    UrlProblem,
};
pub use parse::InputLimits;
pub use request_body::BodyReading;
pub use response::{
    InvalidCookie, NotLocal, Redirect, SameSite, SetCookie, attach_error, response_error,
};
pub use route_error::{RouteError, SchemaLocation, SchemaProblem};
pub use router::{RouteUrls, Router, UrlForError};
pub use schema::{Field, Limit, Schema, UnknownFields};
pub use security::{
    ApiKeyLocation, HttpAuthorizationCredentials, HttpBasicCredentials, InvalidCredentials,
    OAuth2Flow, SecuritySchemeDescription, read_api_key, read_authorization,
    read_basic_credentials, read_bearer_credentials, read_bearer_token,
};
pub use serde_json::Value;
#[cfg(feature = "test-client")]
pub use server::InProcessServer;
#[cfg(all(feature = "test-client", feature = "websocket"))]
pub use server::{InProcessWebSocket, WebSocketHandshake};
pub use server::{Server, ServerError, ServerSetting};
#[cfg(feature = "static-files")]
pub use static_files::StaticFiles;
pub use static_files::{FileError, FileResponse};
#[cfg(feature = "multipart")]
pub use upload::{UploadReader, UploadedFile, UploadedFiles};
pub use validation::RequestValidationError;
#[cfg(feature = "websocket")]
pub use websocket::{
    CloseCode, IntoWebSocketOrigins, InvalidAcceptHeader, InvalidOrigin, Message, WebSocket,
    WebSocketAccept, WebSocketConnection, WebSocketDisconnect, WebSocketException,
    WebSocketHandler, WebSocketLimits, WebSocketOrigins, WebSocketReceiver, WebSocketSender,
    WebSocketSetting,
};
