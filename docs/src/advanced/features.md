# Cargo features

A feature is an optional part of a crate, turned on in `Cargo.toml`.
Every feature of Thermite but `server` is off unless the app turns it on, so an app builds only the parts it uses and none of the crates behind the rest:

```toml
[dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["gzip", "regex"] }
```

| Feature | What it adds | Crate it builds |
|---|---|---|
| `chrono` | Dates and times in models, [Extra data types](../tutorial/extra-data-types.md) | chrono |
| `docs-ui` | The Swagger UI and ReDoc pages, built in with their files and licenses, served where `DocsPaths` names them; turns on `openapi`, [Metadata and docs URLs](../tutorial/metadata.md#docs-urls) | None; about 3 MB of Swagger UI's and ReDoc's JavaScript and CSS in the binary |
| `gzip` | `GZipMiddleware`, [Middleware](../tutorial/middleware.md#gzip) | flate2 |
| `multipart` | Forms sent as `multipart/form-data` and the files in them, `UploadFile`, [Request files](../tutorial/request-files.md) | multer |
| `openapi` | The OpenAPI document, served once `App::docs` is given its path, and the app's settings for it, [Metadata and docs URLs](../tutorial/metadata.md) | None, only Thermite's own code |
| `rate-limit` | `RateLimit`, which counts each client's requests in memory and answers 429 past the limit, for the app, a router or a route, or as a handler checks and charges it, [Rate limiting](rate-limiting.md) | None, only Thermite's own code |
| `regex` | A field's `pattern`, [Validations](../tutorial/validations.md#strings-in-the-query) | regex |
| `server` | On by default: the server and everything an app runs on it, routing, extractors, responses and middleware. Every other feature but `chrono`, `regex`, `time` and `uuid` turns it on. Without it only models build, as [Models without the server](#models-without-the-server) shows | hyper, tokio, http and the crates they use |
| `static-files` | `StaticFiles` and `mount`, [Static files](../tutorial/static-files.md) | None, only Thermite's own code |
| `test-client` | `TestClient`, which sends requests to an app without a socket, [Testing](../tutorial/testing.md) | None, only Thermite's own code |
| `time` | Dates and times from the time crate in models, `Date` as `YYYY-MM-DD` and `OffsetDateTime` as RFC 3339, [Extra data types](../tutorial/extra-data-types.md#dates-from-the-time-crate); turns on time's `serde-human-readable` feature, which writes every time type in the app as text in JSON | time |
| `uuid` | UUIDs in models, [Extra data types](../tutorial/extra-data-types.md) | uuid |
| `websocket` | WebSocket routes, `#[websocket]`, their limits and origins, and, with `test-client`, the test client's `websocket`, [WebSockets](websockets.md) | tokio-tungstenite, with sha1 and rand |

Each page whose code needs a feature says which, and the [API reference](../api/thermite/index.html) marks each item that needs one.

Swagger UI is Apache-2.0 and ReDoc MIT; `docs-ui` serves each one's license beside its files, such as `/docs/LICENSE`, `/docs/NOTICE` and `/docs/swagger-ui-bundle.js.LICENSE.txt`, the names the bundles refer to.

## Without a feature

Code that uses a part whose feature is off doesn't compile, or the app doesn't start; it never runs without it.
The one exception is what describes a route for the docs, which compiles without `openapi` since it changes nothing the route answers.

- Without `gzip`, `GZipMiddleware` doesn't exist, so `use thermite::GZipMiddleware` is a compile error.
- Without `multipart`, `UploadFile` and the file limits (`InputLimits::with_file_limit` and `with_file_size_limit`) don't exist, so a model with a file doesn't compile. A field whose schema is `Schema::file()`, written by hand, makes adding the route fail with `RouteError::FileNeedsMultipart`. A `Form` still reads an urlencoded body, and answers a `multipart/form-data` one with 415, `Unsupported Media Type. Expected application/x-www-form-urlencoded.`
- Without `openapi`, no document can be served: `/openapi.json` answers 404, or a route of the app's own there. The app's settings for the document don't exist, so `App::title`, `version`, `contact`, `license`, `server`, `tag_metadata` and `docs` don't compile, nor do `DocsPaths`, `Contact`, `License`, `Tag`, `ExternalDocs`, `ApiServer` and `OpenApiError`. What describes a route stays and changes nothing it answers: a summary, tags, a doc comment, `deprecated`, `responses(...)`, `include_in_schema` and `Router::tag` compile in either build, so a module of routes doesn't depend on the feature. `App::tag_metadata` describes a tag in the document, so it goes with the feature, while a route's `.tag("items")` stays.
- Without `docs-ui`, `DocsPaths::swagger_ui` and `DocsPaths::redoc` don't exist, so a page can't be named and none of Swagger UI or ReDoc is built in. Turning the feature on serves no page by itself: an app serves only the pages its `DocsPaths` names, so a crate elsewhere in the build that turns `docs-ui` on adds none.
- Serving the document, with `App::docs`, can make an app stop when it starts, with an `OpenApiError`. The document has checks of its own, which run when the app starts and only while it is served: a GET or HEAD route with a fixed path, one without parameters, at the path of the document, a page or one of its files, which the docs would answer in place of, a path no request can have (`OpenApiError::UnmatchablePath`), an absolute URL Swagger UI may reach that isn't plain `http` or `https` (`OpenApiError::UnreachableUrl`), two different models of the same name, which the document's `components` can't tell apart, two different security schemes of the same name, two routes with the same operation id (`OpenApiError::DuplicateOperationId`), or a handler for `RequestValidationError` whose response's schema has a problem (`OpenApiError::InvalidValidationResponse`). Without the document none of these is ambiguous, so they aren't refused.
- Without `rate-limit`, `RateLimit`, `RateLimitKey`, `RateLimited`, `Charge`, `Route::rate_limit` and `Router::rate_limit` don't exist, so an app that limits requests doesn't compile without it.
- Without `regex`, `#[model(pattern = "...")]` is a compile error: "`pattern` needs thermite's `regex` feature". A pattern written by hand with `Schema::pattern` makes adding the route fail with `RouteError::InvalidConstraint`, the reason "`pattern` needs the `regex` feature".
- Without `static-files`, `StaticFiles`, `App::mount` and `Router::mount` don't exist. `FileResponse` needs no feature: a handler can send a file without it.
- Without `test-client`, the whole test client doesn't exist: `TestClient`, every `Test*` type and `InvalidBaseUrl`, and the core's `InProcessServer`, `InProcessWebSocket` and `WebSocketHandshake`. A test can still reach the app through a real `Server` on port `0`, with any HTTP client. Turned on under `[dev-dependencies]`, as [Testing](../tutorial/testing.md) shows, it is built for `cargo test` only, not into the app.
- Without `websocket`, `WebSocket`, `#[websocket]`, `App::websocket`, `Router::websocket`, `Route::websocket`, `WebSocketLimits`, `WebSocketOrigins`, the `websocket_limits` and `websocket_origins` settings and `TestClient::websocket` don't exist. A WebSocket handshake still gets the answer a build with the feature gives one that no WebSocket route takes: 400 or 426 when it is malformed, 403 when it is valid, never the answer of an HTTP route at its path. Middleware sees it as it would with the feature, so `TrustedHostMiddleware` checks its host and `HttpsRedirectMiddleware` sends it to `wss`.
- Without `chrono`, `time` or `uuid`, a model with a date or a UUID doesn't compile, as the type has no schema. Without `time`, a field with `#[serde(with = "time::serde::rfc3339")]` is a compile error too: "`time::serde::rfc3339` needs thermite's `time` feature".

`Schema::exact("password")` needs no feature: it accepts that one string, and the docs and a 422 show it as the pattern `^password$`.
The OAuth2 login forms check `grant_type` this way, so [Security](../tutorial/security.md) needs no feature.

## Models without the server

A server and its clients, such as a CLI or a desktop app, can share one crate of models, so both sides read and write the same types.
That crate turns the default features off, so it builds `#[derive(Model)]`, the schemas and `Patch`, and none of the server:

```toml
[dependencies]
serde = { version = "1", features = ["derive"] }
thermite = { git = "https://github.com/eimantaskat/thermite", default-features = false, features = ["regex", "time", "uuid"] }
time = "0.3"
uuid = { version = "1", features = ["serde"] }
```

```rust
{{#include ../../../examples/shared-models/src/lib.rs:models}}
```

The dates come from the time crate here, and chrono's types work the same way with the `chrono` feature.
The client writes and reads these with serde. The server depends on `thermite` with its default features as well, and uses them in its routes as any other model.
Without `server`, none of hyper, tokio or http is built for the models crate.
The routes, extractors and responses don't exist, nor do the route attributes such as `#[get]` or `#[derive(IntoResponse)]`.
Validation runs only on requests, so a client sends what it builds as it is, and the server refuses anything that doesn't match with a 422.
The example is in [`examples/shared-models`](https://github.com/eimantaskat/thermite/tree/main/examples/shared-models).
