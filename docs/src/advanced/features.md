# Cargo features

A feature is an optional part of a crate, turned on in `Cargo.toml`.
Every feature of Thermite is off unless the app turns it on, so an app builds only the parts it uses and none of the crates behind the rest:

```toml
[dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["gzip", "regex"] }
```

| Feature | What it adds | Crate it builds |
|---|---|---|
| `chrono` | Dates and times in models, [Extra data types](../tutorial/extra-data-types.md) | chrono |
| `gzip` | `GZipMiddleware`, [Middleware](../tutorial/middleware.md#gzip) | flate2 |
| `multipart` | Forms sent as `multipart/form-data` and the files in them, `UploadFile`, [Request files](../tutorial/request-files.md) | multer |
| `openapi` | The OpenAPI document at `/openapi.json`, Swagger UI at `/docs` and ReDoc at `/redoc`, and the app's settings for them, [Metadata and docs URLs](../tutorial/metadata.md) | None, only Thermite's own code |
| `regex` | A field's `pattern`, [Validations](../tutorial/validations.md#strings-in-the-query) | regex |
| `static-files` | `StaticFiles` and `mount`, [Static files](../tutorial/static-files.md) | None, only Thermite's own code |
| `test-client` | `TestClient`, which sends requests to an app without a socket, [Testing](../tutorial/testing.md) | None, only Thermite's own code |
| `uuid` | UUIDs in models, [Extra data types](../tutorial/extra-data-types.md) | uuid |
| `websocket` | WebSocket routes, `#[websocket]`, their limits and origins, and, with `test-client`, the test client's `websocket`, [WebSockets](websockets.md) | tokio-tungstenite, with sha1 and rand |

Each page whose code needs a feature says which.
The API reference on docs.rs marks each item that needs one.

## Without a feature

Code that uses a part whose feature is off doesn't compile, or the app doesn't start; it never runs without it.
The one exception is what describes a route for the docs, which compiles without `openapi` since it changes nothing the route answers.

- Without `gzip`, `GZipMiddleware` doesn't exist, so `use thermite::GZipMiddleware` is a compile error.
- Without `multipart`, `UploadFile` and the file limits (`InputLimits::with_file_limit` and `with_file_size_limit`) don't exist, so a model with a file doesn't compile. A field whose schema is `Schema::file()`, written by hand, makes adding the route fail with `RouteError::FileNeedsMultipart`. A `Form` still reads an urlencoded body, and answers a `multipart/form-data` one with 415, `Unsupported Media Type. Expected application/x-www-form-urlencoded.`
- Without `openapi`, nothing is served at `/openapi.json`, `/docs` or `/redoc`: those paths answer 404, or a route of the app's own there. The app's settings for the document don't exist, so `App::title`, `version`, `contact`, `license`, `server`, `tag(Tag)`, the docs paths and `without_openapi` don't compile, nor do `Contact`, `License`, `Tag`, `ExternalDocs`, `ApiServer` and `OpenApiError`. What describes a route stays and changes nothing it answers: a summary, tags, a doc comment, `deprecated`, `responses(...)`, `include_in_schema` and `Router::tag` compile in either build, so a module of routes doesn't depend on the feature. `App::tag(Tag)` describes a tag in the document, so it goes with the feature, while a route's `.tag("items")` stays.
- Turning `openapi` on can make an app that started without it stop when it starts, with an `OpenApiError`. The document has checks of its own, which run when the app starts: a GET or HEAD route at `/docs`, `/redoc` or `/openapi.json`, which the docs would answer in place of, two different models of the same name, which the document's `components` can't tell apart, two different security schemes of the same name, or a handler for `RequestValidationError` whose response's schema has a problem (`OpenApiError::InvalidValidationResponse`). Without the document none of these is ambiguous, so they aren't refused.
- Without `regex`, `#[model(pattern = "...")]` is a compile error: "`pattern` needs thermite's `regex` feature". A pattern written by hand with `Schema::pattern` makes adding the route fail with `RouteError::InvalidConstraint`, the reason "`pattern` needs the `regex` feature".
- Without `static-files`, `StaticFiles`, `App::mount` and `Router::mount` don't exist. `FileResponse` needs no feature: a handler can send a file without it.
- Without `test-client`, the whole test client doesn't exist: `TestClient`, every `Test*` type and `InvalidBaseUrl`, and the core's `InProcessServer`, `InProcessWebSocket` and `WebSocketHandshake`. A test can still reach the app through a real `Server` on port `0`, with any HTTP client. Turned on under `[dev-dependencies]`, as [Testing](../tutorial/testing.md) shows, it is built for `cargo test` only, not into the app.
- Without `websocket`, `WebSocket`, `#[websocket]`, `App::websocket`, `Router::websocket`, `Route::websocket`, `WebSocketLimits`, `WebSocketOrigins`, the `websocket_limits` and `websocket_origins` settings and `TestClient::websocket` don't exist. A WebSocket handshake still gets the answer a build with the feature gives one that no WebSocket route takes: 400 or 426 when it is malformed, 403 when it is valid, never the answer of an HTTP route at its path. Middleware sees it as it would with the feature, so `TrustedHostMiddleware` checks its host and `HttpsRedirectMiddleware` sends it to `wss`.
- Without `chrono` or `uuid`, a model with a date or a UUID doesn't compile, as the type has no schema.

`Schema::exact("password")` needs no feature: it accepts that one string, and the docs and a 422 show it as the pattern `^password$`, as FastAPI's `pattern="^password$"` does.
The OAuth2 login forms check `grant_type` this way, so [Security](../tutorial/security.md) needs no feature.
