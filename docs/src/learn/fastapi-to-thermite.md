# FastAPI to Thermite

This page puts FastAPI's names beside Thermite's, so an app can be carried over piece by piece.
Each row links to the page that covers it.

## One app in both

```python
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel

app = FastAPI()


class Item(BaseModel):
    name: str
    price: float
    tags: list[str] = []


@app.get("/items/{item_id}")
async def read_item(item_id: int, q: str | None = None):
    if item_id == 0:
        raise HTTPException(status_code=404, detail="Item not found")
    return {"item_id": item_id, "q": q}


@app.post("/items", status_code=201)
async def create_item(item: Item) -> Item:
    return item
```

```rust
{{#include ../../../docs_src/src/bin/fastapi_to_thermite.rs:all}}
```

Both answer `/items/5?q=somequery` with `{"item_id":5,"q":"somequery"}` and `/items/0` with a 404 and `{"detail":"Item not found"}`.
`/items/5` answers `{"item_id":5,"q":null}`, as an unset `Option` is written as `null`.

What changes on the way:

- Parameters are read from a struct, one for the path and one for the query, instead of from the function's signature.
- The dictionary FastAPI returns becomes a struct of its own, `ItemRead`, so the docs know its fields.
- `raise` becomes `return Err(...)`, and the handler's return type says it can fail.
- `status_code=201` becomes `status = 201` on the attribute, [Response models and status codes](../tutorial/response-model.md).
- `uvicorn main:app` becomes the `main` function.

`cargo run -p docs_src --bin fastapi_to_thermite` runs it.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/fastapi_to_thermite.rs:test}}
```

## The app and routes

| FastAPI | Thermite |
| --- | --- |
| `app = FastAPI()` | `App::new()`, [First steps](../tutorial/first-steps.md) |
| `@app.get("/")` | `#[get("/")]` on the function, then `App::new().routes(routes![...])` |
| `@app.get(...)` with `responses=` | `#[get(path, responses(404 = "Item not found", 409 = ("Taken", Conflict)))]`, [Response models](../tutorial/response-model.md#other-responses-in-the-docs) |
| `app.post(path, status_code=201)(handler)` | `App::post(path, handler.status(StatusCode::CREATED))`, with `.response(...)` and `.response_with_body::<T>(...)` from the `Handler` trait |
| `@app.get(..., tags=[...], summary=..., response_description=...)` | `#[get(path, tags("items"), summary = "...", response_description = "...")]`, [Route settings in the docs](../tutorial/path-operation-configuration.md) |
| A docstring on the handler | A `///` doc comment, or `description = "..."` |
| `deprecated=True`, `operation_id=...`, `include_in_schema=False` | `#[deprecated]` on the handler, `operation_id = "..."`, `include_in_schema = false` |
| `FastAPI(title=..., version=...)` | `App::new().title(...).version(...)`, [Metadata and docs URLs](../tutorial/metadata.md) (needs `openapi`) |
| `summary=`, `description=`, `terms_of_service=` | `.summary(...)`, `.description(...)`, `.terms_of_service(...)` (needs `openapi`) |
| `contact={...}`, `license_info={...}` | `.contact(Contact::new().name(...))`, `.license(License::spdx(name, identifier))` (needs `openapi`) |
| `openapi_tags=[{"name": ..., "description": ...}]` | `.tag_metadata(Tag::new(name).description(...))`, once per tag (needs `openapi`) |
| `docs_url=`, `redoc_url=`, `openapi_url=` | `.docs(DocsPaths::new().openapi(...).swagger_ui(...).redoc(...))`, [Docs URLs](../tutorial/metadata.md#docs-urls); `None` is leaving the page out, and leaving out `.docs` serves none (needs `openapi`, and `docs-ui` for the pages) |
| `APIRouter(prefix=..., tags=[...])` | `Router::new().prefix(...).tag(...)`, [Bigger applications](../tutorial/bigger-applications.md) |
| `app.include_router(router)` | `App::include_router(router)?` |
| `uvicorn main:app` | `Server::bind(address).await?.serve(app).await?`, [Server settings](../advanced/server-settings.md) |
| `uvicorn --workers 4` | Nothing to set: one process runs a thread per core, [Concurrency and async](concurrency.md) |
| `uvicorn --root-path /api/v1`, `TestClient(app, root_path=...)` | `Server::with_root_path("/api/v1")`, `TestClient::with_root_path(...)`, [Behind a proxy](../advanced/behind-a-proxy.md) |
| `uvicorn --forwarded-allow-ips` | `Server::with_trusted_proxies(TrustedProxies::new([...])?)`, off by default |
| `uvicorn --uds /run/app/app.sock` | `Server::bind_unix("/run/app/app.sock").await?`, on Unix systems; a file already at the path is refused, and the socket is `0o600` unless `bind_unix_with_permissions` gives another mode, [A Unix socket](../advanced/server-settings.md#a-unix-socket) |
| `servers=[{"url": ..., "description": ...}]`, `root_path_in_servers=False` | `.server(ApiServer::new(url).description(...))`, `.without_root_path_in_servers()` |

## Requests

| FastAPI | Thermite |
| --- | --- |
| `class Item(BaseModel)` | `#[derive(Deserialize, Serialize, Model)] struct Item`, [Request body](../tutorial/body.md) |
| `model_config = {"extra": "forbid"}` | `#[serde(deny_unknown_fields)]` on the struct, [Request body](../tutorial/body.md) |
| `extra="ignore"`, the default | `#[model(unknown_fields = "ignore")]` on the struct, which a model needs if it has no `deny_unknown_fields` |
| `tags: list[str] = []` | `#[model(default)] tags: Vec<String>` |
| `q: str \| None = None` | `q: Option<String>` |
| `limit: int \| None = 5` | `#[model(default = 5)] limit: Option<i64>` |
| `item_id: int` in the path | `Path<T>`, [Path parameters](../tutorial/path-params.md) |
| `q: str` in the query | `Query<T>`, [Query parameters](../tutorial/query-params.md) |
| `Field(gt=0)`, `Query(max_length=50)`, `Path(le=1000)` | `#[model(gt = 0)]`, `#[model(max_length = 50)]`, `#[model(le = 1000)]` on the field, [Validations](../tutorial/validations.md) |
| `item: Item` | `Json<Item>`, [Request body](../tutorial/body.md) |
| `item: Item \| None = None` | `Option<Json<Item>>`, [Request body](../tutorial/body.md#an-optional-body) |
| `Header()`, `Cookie()` | `Header<T>`, `Cookie<T>`, [Header and cookie parameters](../tutorial/header-cookie-params.md) |
| `Form()` | `Form<T>`, [Form data](../tutorial/request-forms.md) |
| `UploadFile` | `UploadFile` as a field of a `Form<T>` model (needs `multipart`), [Request files](../tutorial/request-files.md) |
| `await file.read()`, `await file.read(size)`, `await file.seek(offset)` | `file.bytes().await?`, `file.reader()` with tokio's `AsyncReadExt::read` and `AsyncSeekExt::seek`, [Large files](../tutorial/request-files.md#large-files) |
| `file.file`, a `SpooledTemporaryFile` | `file.in_memory()` while in memory, `file.reader()` wherever it is; there is no path |
| `request: Request` | `request: RequestInfo`, or a `FromRequest` of your own, [Using the request directly](../advanced/using-request-directly.md) |
| `request.client`, `request.url_for(...)` | `request.client()`, `request.url_for(name, [(parameter, value)])`, [Using the request directly](../advanced/using-request-directly.md) |
| `request.url`, `request.url.scheme`, `request.scope["root_path"]` | `request.url()`, `request.scheme()`, `request.root_path()` |
| `request.state.user` | `Extension<User>`, [Using the request directly](../advanced/using-request-directly.md) |

## Responses and errors

| FastAPI | Thermite |
| --- | --- |
| `return item` with `response_model=Item` | Return `Json<Item>`, [Response models and status codes](../tutorial/response-model.md) |
| `status_code=201` | `#[post("/items", status = 201)]` |
| `response.status_code = 202` in the handler | `response.set_status(StatusCode::ACCEPTED)` on a `ResponseParts`, or return `(StatusCode::ACCEPTED, Json(item))` |
| `response: Response` to set headers | `response: ResponseParts` and `response.insert_header(...)`, [Response headers, cookies and status](../advanced/response-parts.md) |
| `response.set_cookie(...)`, `response.delete_cookie(...)` | `response.set_cookie(&SetCookie::new(...))?`, `response.delete_cookie(...)?` |
| `Response`, `JSONResponse` | `Response`, built with `Response::new(Body::from(...))`, [Return a response directly](../advanced/response-directly.md) |
| `HTMLResponse`, `PlainTextResponse`, `response_class=` | Return `Html(...)` or `PlainText(...)`, [Custom responses](../advanced/custom-response.md) |
| `RedirectResponse(url)` | `Redirect::to(url)`, with `.with_status(...)` for `status_code=`; `Redirect::try_to_local(next)` for a target the request names |
| `FileResponse(path, filename=...)` | `FileResponse::new(path).filename(...)` |
| `StreamingResponse` | `StreamingResponse`, [Stream data](../advanced/stream-data.md) |
| `EventSourceResponse` | `EventSourceResponse` of `ServerSentEvent`s, [Server-sent events](../advanced/server-sent-events.md) |
| `raise HTTPException(404, ...)` | `return Err(HttpError::new(StatusCode::NOT_FOUND, ...))`, [Handling errors](../tutorial/handling-errors.md) |
| `@app.exception_handler(E)` | `App::exception_handler(\|request: &RequestInfo, error: &E\| ...)`, [Exception handlers](../advanced/exception-handlers.md) |
| `fastapi.exception_handlers` | `thermite::exception_handlers`, [Exception handlers](../advanced/exception-handlers.md#reusing-the-default-handlers) |
| `RequestValidationError` | `RequestValidationError` |

## Dependencies and security

| FastAPI | Thermite |
| --- | --- |
| `Depends(get_db)` | `Depends<T>` for a `T` that implements `Dependency`, [Dependencies](../tutorial/dependencies.md) |
| `Depends(get_id, use_cache=False)` | `const RESOLVES: Resolves = Resolves::EachUse` on the dependency, [Dependencies](../tutorial/dependencies.md#a-dependency-resolved-for-each-use) |
| A sub-dependency | `type Needs = (...)` in the `Dependency` |
| `@app.get(..., dependencies=[Depends(verify_key)])` | `#[get(..., dependencies(VerifiedKey))]`, or `handler.dependency::<VerifiedKey>()`, [Dependencies on routes, routers and the app](../tutorial/route-dependencies.md) |
| `APIRouter(dependencies=[...])`, `FastAPI(dependencies=[...])` | `Router::dependency::<T>()`, `App::dependency::<T>()` before the routes |
| A dependency with `yield` | `close` in the `Dependency`, with `const CLOSES` for `scope=`, [Dependencies with yield](../tutorial/dependencies-with-yield.md) |
| `app.dependency_overrides[get_user] = override` | `App::dependency_override(\|\| async { Ok(...) })`, [Testing dependencies with overrides](../advanced/testing-dependencies.md) |
| `OAuth2PasswordBearer(tokenUrl="token")` | `#[derive(SecurityScheme)]` with `#[security(oauth2_password, token_url = "token")]`, [Security](../tutorial/security.md) |
| `APIKeyHeader`, `HTTPBasic`, `HTTPBearer` | `#[security(api_key, header = ...)]`, `#[security(http_basic)]`, `#[security(http_bearer)]` |
| `HTTPBasic(realm=...)`, `HTTPBearer(bearerFormat=...)` | `#[security(http_basic, realm = ...)]`, `#[security(http_bearer, bearer_format = ...)]` |
| `OAuth2AuthorizationCodeBearer`, `OpenIdConnect` | `#[security(oauth2_authorization_code, authorization_url = ..., token_url = ...)]`, `#[security(open_id_connect, open_id_connect_url = ...)]` |
| `OAuth2PasswordRequestForm` | `Form<OAuth2PasswordRequestForm>`, [Security](../tutorial/security.md) |
| `scopes={...}`, `refreshUrl=` on an OAuth2 scheme | `scopes("me" = "...")`, `refresh_url = ...` in `#[security(...)]` |
| `Security(get_current_user, scopes=["items"])`, `SecurityScopes` | `#[get(..., scopes("items"))]` and the `SecurityScopes` extractor, [OAuth2 scopes](../advanced/oauth2-scopes.md) |

## The rest of an app

| FastAPI | Thermite |
| --- | --- |
| `@app.middleware("http")` | `App::middleware(\|request: Request, next: Next\| ...)`, [Middleware](../tutorial/middleware.md) |
| A Starlette `BaseHTTPMiddleware` class | A type implementing `Middleware`, [Advanced middleware](../advanced/middleware.md) |
| `CORSMiddleware`, `GZipMiddleware` | `CorsMiddleware`, [CORS](../tutorial/cors.md); `GZipMiddleware` (needs `gzip`), [Middleware](../tutorial/middleware.md#gzip) |
| `TrustedHostMiddleware`, `HTTPSRedirectMiddleware` | `TrustedHostMiddleware::new([...])?`, `HttpsRedirectMiddleware::new([...])?`, [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides) |
| Security headers set by hand in a middleware | `SecurityHeadersMiddleware::new()`, and `HttpsRedirectMiddleware::hsts` for `Strict-Transport-Security`, [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides) |
| `BackgroundTasks` | `BackgroundTasks`, [Background tasks](../tutorial/background-tasks.md) |
| `app.state`, a module-level global | `App::state(value)` and `State<T>` |
| `lifespan=` | A `Resource` added with `App::resource::<T>()`, [Lifespan events](../advanced/events.md) |
| `app.mount("/static", StaticFiles(directory="static"))` | `App::mount("/static", StaticFiles::new("static"))?` (needs `static-files`), [Static files](../tutorial/static-files.md) |
| `@app.websocket("/ws")` | `#[websocket("/ws")]` (needs `websocket`), [WebSockets](../advanced/websockets.md) |
| `await websocket.accept(subprotocol=..., headers=...)` | `socket.accept_with(WebSocketAccept::new().with_subprotocol(...)?.with_header(...)?).await?`, [WebSockets](../advanced/websockets.md#closing-with-a-code) |
| `raise WebSocketException(code=..., reason=...)` | `return Err(WebSocketException::new(code).with_reason(...))`, [WebSockets](../advanced/websockets.md#closing-with-a-code) |
| `async for text in websocket.iter_text():` | `while let Some(text) = texts.next().await`, with `let mut texts = connection.iter_text();`, [WebSockets](../advanced/websockets.md#closing-with-a-code) |
| A `ConnectionManager` sending to every client | `into_split()` and a `tokio::sync::broadcast` channel, [WebSockets](../advanced/websockets.md#sending-to-every-client) |
| `TestClient(app)` | `TestClient::start(app).await?` (needs `test-client`), [Testing](../tutorial/testing.md) |
| `with TestClient(app) as client:` | `TestClient::start(app).await?.run(async \|client\| { ... }).await`, [Testing](../tutorial/testing.md#run) |
| `TestClient(app, base_url="https://example.com")` | `TestClient::with_base_url("https://example.com")`, [Testing](../tutorial/testing.md#the-base-url-and-redirects-left-as-they-are) |
| `client.cookies.set(...)`, `client.cookies.get(...)` | `client.set_cookie(TestCookie::new(...))?`, `client.cookie(...)`, [Testing](../tutorial/testing.md#cookies-and-redirects) |
| `client.get(..., follow_redirects=False)` | `client.get(...).follow_redirects(false)` |

## Habits to change

- **Handlers are `async fn`.** There is no `def` handler run in a thread pool; blocking work goes through `spawn_blocking`, as [Concurrency and async](concurrency.md) shows.
- **Mistakes in routes fail at startup.** Two routes with the same method and path, or a path parameter missing from the path, make `routes` return a `RouteError` before the server answers a request.
- **Mistakes in types fail at build time.** A handler argument Thermite can't read, or a response it can't document, is a compiler error, which [Rust in a handler](rust-in-a-handler.md#traits) helps to read.
- **A `String` is plain text.** `return "x"` in FastAPI sends the JSON string `"x"`; a handler returning a `String` sends `x` as plain text, and `Json(text)` sends JSON.

The behaviour that differs in smaller ways, and what Thermite doesn't have yet, is on the next page, [Differences from FastAPI](differences.md).
