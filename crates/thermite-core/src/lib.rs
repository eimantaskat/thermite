//! The runtime of Thermite, driven by data: the server, routing, validation, errors and OpenAPI.
//!
//! Routes are described as data, with [`RouteDescription`], so the core validates requests
//! and, with the `openapi` feature, writes the OpenAPI document without knowing a handler's
//! argument types. Apps are usually built with the `thermite` crate, which re-exports what they
//! need from here.
//!
//! Everything but schemas needs the `server` feature, on by default. Without it only
//! [`Schema`], [`Field`] and the types they use build, with no HTTP or async dependencies,
//! for a crate of models shared between a server and its clients.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// nearly every item needs `server`, which is on by default, so the reference marks only the other features
#![cfg_attr(docsrs, doc(auto_cfg(hide(feature, values("server")))))]
#![warn(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]
// the docs of schemas link to the server's items, which docs.rs always builds
#![cfg_attr(not(feature = "server"), allow(rustdoc::broken_intra_doc_links))]

#[cfg(feature = "server")]
mod arguments;
#[cfg(feature = "server")]
mod background;
#[cfg(feature = "server")]
mod body;
#[cfg(feature = "server")]
mod connection;
#[cfg(feature = "server")]
mod decoder;
#[cfg(feature = "server")]
mod description;
// a way in for the fuzz targets, present only in test builds and where cargo-fuzz sets `--cfg fuzzing`
#[cfg(all(feature = "server", any(test, fuzzing)))]
#[doc(hidden)]
pub mod fuzzing;
#[cfg(feature = "server")]
mod handler;
#[cfg(feature = "server")]
mod handshake;
#[cfg(feature = "server")]
mod http_error;
#[cfg(feature = "server")]
mod middleware;
#[cfg(feature = "openapi")]
mod openapi;
#[cfg(feature = "server")]
mod parse;
#[cfg(feature = "rate-limit")]
mod rate_limit;
#[cfg(feature = "server")]
mod request_body;
#[cfg(feature = "server")]
mod response;
#[cfg(feature = "server")]
mod route_error;
#[cfg(feature = "server")]
mod router;
// validating and checking schemas is left to request handling, which the server builds
#[cfg_attr(not(feature = "server"), allow(dead_code))]
mod schema;
#[cfg(feature = "server")]
mod security;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
mod shutdown;
#[cfg(feature = "server")]
mod static_files;
#[cfg(feature = "server")]
mod timeout_range;
// a file's marker is read only by request handling
#[cfg_attr(not(feature = "server"), allow(dead_code))]
mod upload;
// validation runs only on requests
#[cfg_attr(not(feature = "server"), allow(dead_code))]
mod validation;
#[cfg(feature = "websocket")]
mod websocket;

#[cfg(feature = "server")]
pub use arguments::Arguments;
#[cfg(feature = "server")]
pub use background::{
    BackgroundTasks, BackgroundTasksFinished, attach_background_tasks, attach_final_task,
    attach_request_background_tasks, request_background_tasks,
};
#[cfg(feature = "server")]
pub use body::{Body, BodyError, BoxError};
#[cfg(feature = "server")]
pub use connection::{
    InvalidProxy, TrustedProxies, base_url, client_address, request_url, root_path, scheme,
};
#[cfg(feature = "server")]
pub use decoder::{BodyDecoder, deserialize_checked};
#[cfg(feature = "server")]
pub use description::{Parameter, ParameterLocation, ResponseDescription, RouteDescription};
#[cfg(feature = "server")]
pub use handler::{Request, RequestHandler, Response, RouteHandler};
#[cfg(feature = "server")]
pub use http_error::HttpError;
#[cfg(feature = "gzip")]
pub use middleware::GZipMiddleware;
#[cfg(feature = "server")]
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
#[cfg(feature = "server")]
pub use parse::InputLimits;
#[cfg(feature = "rate-limit")]
pub use rate_limit::{
    Charge, InvalidRateLimit, RateLimit, RateLimitBuilder, RateLimitKey, RateLimited,
};
#[cfg(feature = "server")]
pub use request_body::BodyReading;
#[cfg(feature = "server")]
pub use response::{
    InvalidCookie, NotLocal, Redirect, SameSite, SetCookie, attach_error, response_error,
};
#[cfg(feature = "server")]
pub use route_error::{RouteError, SchemaLocation};
#[cfg(feature = "server")]
pub use router::{RouteUrls, Router, UrlForError};
pub use schema::{Field, Limit, Schema, SchemaProblem, UnknownFields};
#[cfg(feature = "server")]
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
#[cfg(feature = "server")]
pub use server::{RequestId, RequestIds, Server, ServerError, ServerSetting};
#[cfg(feature = "static-files")]
pub use static_files::StaticFiles;
#[cfg(feature = "server")]
pub use static_files::{FileError, FileResponse};
#[cfg(feature = "multipart")]
pub use upload::{UploadReader, UploadedFile, UploadedFiles};
#[cfg(feature = "server")]
pub use validation::RequestValidationError;
#[cfg(feature = "websocket")]
pub use websocket::{
    CloseCode, IntoWebSocketOrigins, InvalidAcceptHeader, InvalidOrigin, Message, WebSocket,
    WebSocketAccept, WebSocketConnection, WebSocketDisconnect, WebSocketException,
    WebSocketHandler, WebSocketLimits, WebSocketOrigins, WebSocketReceiver, WebSocketSender,
    WebSocketSetting,
};
