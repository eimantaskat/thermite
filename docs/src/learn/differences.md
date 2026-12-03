# Differences from FastAPI

Thermite follows FastAPI's behaviour where it can: the same 422 body, the same status codes, the same names.
This page lists where it doesn't, so a client written for a FastAPI service, or a habit carried over from one, doesn't meet them by surprise.
Each item links to the page that explains it.

## Types and validation

- Integers are 64 bits at most: a number beyond an `i64`, or the type's own range for the other widths, answers 422, where Pydantic's `int` takes any size. [Extra data types](../tutorial/extra-data-types.md#integer-widths)
- A field's default must be within its own limits, such as `gt` or `max_length`, or `app()` returns an error, where Pydantic only checks a default when asked to. [Validations](../tutorial/validations.md#fields-of-a-body)
- A limit on a type it can't apply to, such as `max_length` on a `bool`, is refused when the route is added rather than when the model is defined. [Validations](../tutorial/validations.md#where-a-limit-doesnt-fit)
- A field's `pattern` needs the `regex` feature, `GZipMiddleware` the `gzip` feature, `StaticFiles` the `static-files` feature, the OpenAPI document and docs pages the `openapi` feature, and WebSockets the `websocket` feature, where FastAPI always has them, and `TestClient` the `test-client` feature, as FastAPI's needs httpx installed: every feature is off unless the app turns it on, so an app builds only the parts it uses. [Cargo features](../advanced/features.md)
- Limits apply to a field as a whole; Pydantic's `list[Annotated[str, Field(max_length=3)]]`, which limits each item, has no counterpart, nor do `gt` on a date or Pydantic's `max_digits` and `decimal_places`. [Validations](../tutorial/validations.md)
- A date and time is either with its time zone (`DateTime`) or without (`NaiveDateTime`), where Pydantic's `datetime` takes both; a `time` with an offset is refused, since `NaiveTime` can't hold one. [Extra data types](../tutorial/extra-data-types.md)
- Pydantic's `timedelta` has no counterpart, since chrono's `TimeDelta` can't be read by serde; a number of seconds stands in for it. [Extra data types](../tutorial/extra-data-types.md)
- A map's keys are always text; Pydantic's `dict[int, float]` has no counterpart. [Extra data types](../tutorial/extra-data-types.md#sets-and-maps)
- An enum is a string enum of plain variants; Pydantic's `IntEnum` and enums holding data have no counterpart. [Path parameters](../tutorial/path-params.md#predefined-values)
- Each form field is part of a `Form<T>` model; FastAPI also takes them one by one, `username: str = Form()`. [Form data](../tutorial/request-forms.md)
- A model has no default for fields it doesn't have: it refuses them with serde's `#[serde(deny_unknown_fields)]`, Pydantic's `extra="forbid"`, or drops them with `#[model(unknown_fields = "ignore")]`, Pydantic's default, and one that says neither doesn't compile. Dropping them hides a client's misspelt field, so the choice is written down; serde refuses them as validation does, so a body is still read by serde alone. [Request body](../tutorial/body.md), [Form data](../tutorial/request-forms.md#forbid-extra-form-fields)
- A query model that forbids unknown fields refuses a parameter nothing on the route declares, its dependencies and an API key in the query included, where FastAPI's query model takes the whole query and refuses a parameter a dependency declares. The errors for unknown parameters come after those of the route's last query parameter, wherever the model that forbids them is declared. [Query parameters](../tutorial/query-params.md#unknown-parameters)
- A header or cookie model always ignores unknown fields, and one that forbids them stops the app starting, as requests carry headers and cookies no route declares. [Header and cookie parameters](../tutorial/header-cookie-params.md)

## Strict input

Pydantic's default mode converts a value that is close enough to the type asked for. Thermite takes a value only in the forms its type is written in: JSON's own types in a body, and JSON's grammar for numbers and RFC 3339 for dates in text, so a quoted number, a trimmed space or a misspelt word isn't read as something else.

- A JSON body keeps its types: `"42"` is not an integer, `4.0` is not an integer, `1` and `"true"` are not booleans, and `"45.2"` is not a number; each answers 422 with Pydantic's strict-mode error (`int_type`, `bool_type`, `float_type`). [Request body](../tutorial/body.md#what-thermite-does-with-it)
- Text from the path, the query, a header, a cookie or a form is read with JSON's grammar for numbers, so `+4`, `04`, ` 4` and, for an integer, `4.0` answer 422, where Pydantic trims the text and reads them. [Query parameters](../tutorial/query-params.md#booleans-and-numbers)
- A boolean read from text is `true`, `false`, `1` or `0`; Pydantic also reads `on`, `yes`, `y`, `t` and their opposites in any case, so an HTML checkbox needs `value="true"`. [Query parameters](../tutorial/query-params.md#booleans-and-numbers), [Form data](../tutorial/request-forms.md)
- Dates and times are read as RFC 3339 writes them: a `T` between the date and the time, seconds always, a fraction after `.`, an offset of `Z` or `+02:00`. Pydantic also reads a space or `_` for the `T`, a time without seconds, a `,` before the fraction, an offset without its colon, a date alone as a datetime, and a number of seconds since 1970 as a timestamp. `-00:00`, RFC 3339's unknown offset, is refused, where Pydantic reads it as UTC. [Extra data types](../tutorial/extra-data-types.md)
- A body sent without a `Content-Type`, or under one the route doesn't read, answers 415 naming the media types it reads, where FastAPI answers 422 for a JSON route, validating the body as text, and reads a form route's body as an empty form. A body that says what it is can't be read as something else. JSON or an urlencoded form under a `charset` other than UTF-8 answers 415 too, which FastAPI reads anyway. An empty body is no body whatever its `Content-Type`, as in FastAPI. [Defaults and limits](../advanced/defaults-and-limits.md#one-answer-for-each-kind-of-refusal)
- A `%` not followed by two hex digits, or escapes that decode to invalid UTF-8, answer 400 in the path, in the query of a route that reads it and in an urlencoded form, where Starlette keeps a bad escape as it is and turns bad UTF-8 into U+FFFD, so two different requests could read as the same text. An urlencoded form that isn't UTF-8 answers 400 too, where Starlette reads it as latin-1. A route or mount path with a bad escape is refused when it is added. [Defaults and limits](../advanced/defaults-and-limits.md#one-answer-for-each-kind-of-refusal)
- No setting brings the lax mode back.

## Validation errors

- A 422 lists at most 100 errors, and validation stops once it has found them, where Pydantic lists every one; a large body of invalid items could otherwise make the answer many times larger than the request. [Defaults and limits](../advanced/defaults-and-limits.md#validation-errors)
- An error's `input` is cut to 1 KiB of JSON, keeping its type, where Pydantic echoes the whole value, so a missing field's error doesn't repeat a large body. [Defaults and limits](../advanced/defaults-and-limits.md#validation-errors)
- A password field is echoed as `"**********"`, in any error and inside any object an error echoes, as is a list, map or model that would hold one but was sent in another shape, where FastAPI echoes `OAuth2PasswordRequestForm`'s password as it was sent; the 422 body ends up in logs and in the browser. [Defaults and limits](../advanced/defaults-and-limits.md#validation-errors)

## Values given twice

- A single value sent more than once answers 422 `multiple_values`, a type Pydantic doesn't have, for a query, header or cookie parameter or a form field, where Starlette takes the last value, or the first header. Picking one hides a client's mistake, and two parts of a stack picking differently can be used to slip one value past a check. [Defaults and limits](../advanced/defaults-and-limits.md#a-value-given-twice)
- A JSON body whose object repeats a key answers 422 `json_invalid`, where Python's JSON parser takes the last one. [Defaults and limits](../advanced/defaults-and-limits.md#a-value-given-twice)
- A second `Cookie`, `Authorization`, `Content-Type` or `Host` header answers 400, where Starlette reads only the first, and a security scheme whose API key is sent twice answers 401, even an optional one. A client sends each of these headers once. [Defaults and limits](../advanced/defaults-and-limits.md#a-value-given-twice)

## Responses

- A handler returning a `String` sends it as plain text, and the docs list it as `text/plain`, where FastAPI's `return "x"` sends the JSON string `"x"`. [Response models and status codes](../tutorial/response-model.md)
- A status chosen as the handler runs, with `(StatusCode, body)`, isn't listed in the docs; `status = 201` on the attribute is, as FastAPI's `status_code=` is. [Response models and status codes](../tutorial/response-model.md)
- Two responses `responses(...)` lists at one status, or one beside the handler's own, are merged into one entry whose descriptions are joined with "or" and whose bodies are `anyOf`, where FastAPI's `responses=` entry replaces the description of the route's own. [Response models and status codes](../tutorial/response-model.md#other-responses-in-the-docs)
- Headers and cookies set on `ResponseParts` are added to a `Response` the handler built or a `Redirect` too, where FastAPI drops those of its `response` parameter when the handler returns a `Response`. [Response headers, cookies and status](../advanced/response-parts.md)
- There is no `response_class=`: the return type gives the docs its media type, as `Html<T>` lists `text/html`. A `FileResponse` returned by an exception handler answers a 500, since only a handler gets the request it reads the file for. [Custom responses](../advanced/custom-response.md)
- A cookie is `Secure` and `HttpOnly` unless `.secure(false)` or `.http_only(false)` says otherwise, where Starlette sets neither unless asked. A session cookie left readable by scripts or sent over plain HTTP is the mistake that goes unnoticed; Chrome and Firefox treat `http://localhost` as secure, so local development there isn't affected, though Safari is. A cookie with `.partitioned()` and `.secure(false)` is refused, as browsers drop it. [Response headers, cookies and status](../advanced/response-parts.md#cookies)
- A cookie whose path or domain holds a `;` is refused, where Starlette writes it into the header as it is, and so is one with `SameSite=None` but not `Secure`, which browsers drop. A `FileResponse`'s `ETag` is the one `StaticFiles` sends, not Starlette's MD5 of the time and size. [Custom responses](../advanced/custom-response.md)
- `Redirect::try_to_local` redirects to a target the request names, such as `?next=`, only if it is a path on this site, refusing `//host`, `/\host` and whole URLs. Starlette has nothing like it, so a FastAPI app that passes `next` to `RedirectResponse` sends users wherever a link says. [Custom responses](../advanced/custom-response.md#redirects-to-a-page-the-request-names)
- A handler can't stream by yielding; it returns a `StreamingResponse` or an `EventSourceResponse` built from a stream. Both are listed in the docs as a 200 without content, where FastAPI lists a streamed response as JSON and events as `text/event-stream` with a schema for them. [Stream data](../advanced/stream-data.md), [Server-sent events](../advanced/server-sent-events.md)

## Errors

- Exception handlers are plain functions of the request and the error, not `async`, so they can't wait on anything. There is no handler for `WebSocketRequestValidationError`, since a WebSocket whose parameters fail validation answers a 403 without reaching one. [Exception handlers](../advanced/exception-handlers.md)
- A `RequestValidationError` handler that answers with a `(StatusCode, body)` pair leaves the docs listing no error for an invalid request. [Handling errors](../tutorial/handling-errors.md)

## Dependencies

- A dependency with `yield` is a `Dependency` with a `close` and a `const CLOSES` saying when it runs. Parameters are validated before any dependency resolves, so a 422 closes nothing, where FastAPI raises it into the dependencies it set up; a `close` can't turn the handler's error into a success; and when a request ends early, such as when the client goes away, the dependencies close on a task of their own rather than in place. [Dependencies with yield](../tutorial/dependencies-with-yield.md)
- `App::dependency_override` replaces a dependency in tests, but the parameters validated stay those of the dependency it overrides, where FastAPI validates the override's. The override is a closure taking nothing, so it can't read the request or need other dependencies, and it is set while building the app, not changed on one already running. [Testing dependencies with overrides](../advanced/testing-dependencies.md)
- `use_cache=False` isn't there. [Dependencies](../tutorial/dependencies.md)
- `App::dependency`, FastAPI's `FastAPI(dependencies=)`, counts for the routes added after it, so it comes before them; added after a route, the app refuses to start. `include_router` takes no `dependencies=`: a router around the included one has them. [Dependencies on routes, routers and the app](../tutorial/route-dependencies.md)

## Security

- OAuth2 scopes belong to the route, `scopes("items", "me")`, not to a dependency as with FastAPI's `Security(dep, scopes=[...])`, so they don't add up through the dependencies, and a dependency resolves once per request whatever the scopes. A route with scopes that nothing it runs reads through `SecurityScopes` stops the app starting. The docs list them beside the route's OAuth2 and OpenID Connect schemes only, where FastAPI lists them beside every scheme a scoped dependency reads. [OAuth2 scopes](../advanced/oauth2-scopes.md)
- `OAuth2PasswordRequestForm` is read with `Form<T>`, as a model, so the docs list it under its own name rather than as `Body_login_token_post`, and a 422 for a missing field shows the whole form as its `input`. Its `client_secret` is marked as a password inside the `anyOf`, where FastAPI marks it beside it. `OAuth2PasswordRequestFormStrict` marks its `password` and `client_secret` as passwords too, where FastAPI's strict form doesn't, so a 422 never echoes them. [Security](../tutorial/security.md)
- `HTTPDigest` and the bare `OAuth2`, `HTTPBase` and `APIKeyBase` classes aren't there.

## Forms and files

- An urlencoded form needs no feature, and multipart forms need the `multipart` feature, where FastAPI needs python-multipart installed for any form, urlencoded too, as Starlette reads both with it. Without the feature a multipart body answers 415 and a form holding a file fails when its route is added. [Cargo features](../advanced/features.md)
- An upload is kept in memory, never on disk as FastAPI's `UploadFile` does with a large one, so the body limit, 2 MiB by default, also bounds a file. [Request files](../tutorial/request-files.md)
- A file is limited to 1 MiB by default, where Starlette bounds it only by what it spools to disk; `App::input_limits` raises it, or `input_limits` on a route or router for that route alone. A text field or file past its size limit answers 413, where Starlette answers 400, so every refusal for size has one status. [Request files](../tutorial/request-files.md#size-limit)
- An urlencoded form holds at most 1,000 fields, answered with 400, each value at most 1 MiB, answered with 413, as a multipart one does, and a query string at most 1,000 parameters, answered with 400; Starlette bounds neither. The form, file and query limits are settings of the app, where Starlette's are arguments of `request.form()` that FastAPI never passes. [Defaults and limits](../advanced/defaults-and-limits.md#forms-and-files)
- There is no `bytes` parameter for a file's content; it is `UploadFile::content`.
- A form model holding files is listed in the docs under `multipart/form-data`, where FastAPI lists it under `application/x-www-form-urlencoded`, which can't carry a file.
- A multipart body cut short answers 400, where Starlette reads the parts before the cut. A preamble before the first boundary is skipped, where Starlette refuses it. A filename, a field name or a text field that isn't UTF-8 isn't read as latin-1 (a text field answers 400), and a `charset` on the request's content type is ignored.

## Middleware

- `CorsMiddleware` takes `allow_origin_fn(|origin| ...)` in place of `allow_origin_regex`, and the function must check the whole origin itself. An origin that isn't UTF-8 matches only `"*"`. [CORS](../tutorial/cors.md)
- `CorsMiddleware` refuses `"*"` with `allow_credentials(true)` when it is built, where Starlette answers each request with the origin it came from, so any site could read responses sent with a logged-in user's cookies. [CORS](../tutorial/cors.md)
- `GZipMiddleware` compresses an empty stream, into 20 bytes, where Starlette sends it as it is. [Middleware](../tutorial/middleware.md#gzip)
- There is no pure ASGI middleware that sees the body as it arrives. A middleware sees a WebSocket handshake only when its `runs_on_handshakes` says so, as `TrustedHostMiddleware` and `HttpsRedirectMiddleware` do, so one written to check hosts or credentials leaves the WebSocket routes open unless it opts in. [Advanced middleware](../advanced/middleware.md)
- `HttpsRedirectMiddleware::new` takes the hosts it redirects, as `TrustedHostMiddleware` does, and answers 400 to a plain request for any other, or with no `Host` header, where Starlette's redirects to whatever host the request names, or to the server's address without one. [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides)
- `TrustedHostMiddleware` and `HttpsRedirectMiddleware` refuse an empty host list when they are built, where Starlette's `TrustedHostMiddleware` takes it and answers 400 to every request. They also refuse a pattern that is not a bare host, such as `example.com:8000`, which no request could match, and an empty host `""`, which in Starlette lets through a request with no `Host` header, and here would match nothing, since such a request is refused before matching. [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides)
- `HttpsRedirectMiddleware::hsts` is new: Starlette's `HTTPSRedirectMiddleware` sends no `Strict-Transport-Security`. `Hsts::preload` refuses a max-age under a year or a header without `includeSubDomains`, which the preload list would turn down. [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides)
- `SecurityHeadersMiddleware` is new: Starlette has nothing that sends `X-Content-Type-Options`, `X-Frame-Options` or `Referrer-Policy`. It is opt-in, like the other middleware, and keeps a header a route already set. [Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides)
- `TrustedHostMiddleware` reads the `Host` header with the `http` crate's parser, which may accept a few hosts Starlette's pattern refuses, such as one with `_`.

## Static files

- The `ETag` is the file's modification time in nanoseconds and its size, in hex, in the format nginx uses, where Starlette hashes them with MD5. [Static files](../tutorial/static-files.md)
- The content type comes from a table built in, the defaults of Python 3.14, where Python also reads the system's `mime.types` or the Windows registry; `.tar.gz` is `application/gzip`, where Python says `application/x-tar`.
- With `html`, the redirect to a directory's trailing slash has a `Location` of the path only, where Starlette writes the whole URL from the `Host` header.
- `/static` without its slash goes straight to the file lookup, where Starlette's router first redirects it to `/static/`.
- A name starting with a dot, such as `.env` or `.git`, answers 404 unless `serve_hidden_files(true)`, but for `.well-known` at the top, where Starlette serves every file in the directory. [Static files](../tutorial/static-files.md#hidden-files)
- Files are sent with `X-Content-Type-Options: nosniff`, by `StaticFiles` and `FileResponse` alike, which Starlette leaves out.
- Routes are tried before mounts, wherever a mount was added, and the deepest mount answers first, where Starlette goes by the order they were added.
- Only `StaticFiles` can be mounted, not a sub-application.

## WebSockets

- Without the `websocket` feature a handshake is still a handshake: it gets 403, or 400 or 426 when malformed, as one no WebSocket route takes does. uvicorn without a WebSocket library logs a warning and passes the handshake to the app as a plain HTTP request, so an HTTP route at its path answers it, and what a route answers then depends on what is installed. [Cargo features](../advanced/features.md)
- A handshake refused by a dependency is answered with the dependency's rejection, such as a 403 with a JSON body, where FastAPI's example raises `WebSocketException`, answered with a 403 without one. A path, query, header or cookie that fails validation answers an empty 403, as in FastAPI. [WebSockets](../advanced/websockets.md)
- A handshake from a page of another origin is refused with 403 unless the route allows it with `WebSocketOrigins`, where FastAPI, Starlette and uvicorn accept a handshake from any page, so a page of another origin can talk to the app with the cookies the browser sends it, or reach an app on the user's network. The same origin compares the host and port of `Origin` and `Host` and not the scheme, so a proxy that ends TLS still passes; a handshake without `Origin`, from a client that isn't a browser, is let through. [WebSockets](../advanced/websockets.md#which-pages-may-connect)
- A message from the client is limited to 1 MiB, where uvicorn's `ws_max_size` is 16 MiB, so an app can't be made to hold 16 MiB per connection without asking for it. [WebSockets](../advanced/websockets.md#message-size-pings-and-idle-clients)
- A client that sends no message for 5 minutes is closed with 1001, where uvicorn keeps it as long as it answers pings, so a client can't hold a connection open by answering pings alone.
- The server reads one message ahead of the handler, where uvicorn queues up to 32, and a message the handler doesn't take within 5 minutes closes the connection with 1011. While it waits nothing more is read, so without that bound a handler that never receives would hold a gone client for good. [WebSockets](../advanced/websockets.md#message-size-pings-and-idle-clients)
- Pings follow uvicorn's 20 s interval and 20 s timeout. A client that misses one is dropped without a close frame, where uvicorn's websockets library sends 1011 "keepalive ping timeout" first, since a client that stopped answering is unlikely to read it and waiting on it would hold the connection longer. A client that doesn't take a message the server sends within the ping timeout is dropped the same way, where uvicorn waits on it.
- Compression, extra headers on accept, `WebSocketException` and `iter_text()` aren't there yet, nor is splitting a connection to send and receive from two tasks.

## The request

- A handler takes `RequestInfo` for what FastAPI's `request: Request` gives, without the body, and `Extension<T>` for a value a middleware stored, FastAPI's `request.state`. The client's address is a `SocketAddr`, so the test client reports `127.0.0.1:50000` where FastAPI's reports `testclient`. `url_for` percent-encodes the values, where Starlette puts them in as they are, and a mount can't be named for it yet. [Using the request directly](../advanced/using-request-directly.md)
- The root path is set on the server, as FastAPI now recommends, not on the app; FastAPI's deprecated `FastAPI(root_path=...)` also let a route match with the prefix in front, which Thermite never does. With no `servers` given, the root path's entry goes after `info` in the document, where FastAPI puts it last. [Behind a proxy](../advanced/behind-a-proxy.md)
- The forwarded headers are read only from the proxies given, where uvicorn trusts `127.0.0.1` and `::1` by default. An `X-Forwarded-For` entry that isn't an IP address, such as `unknown`, leaves the client the proxy's address, where uvicorn reports `unknown`; trusted proxies are IP addresses or networks, not other names. The `Forwarded` header and server variables in `servers` aren't there yet.

## Lifespan and background tasks

- The deprecated `@app.on_event` hooks have no counterpart, and a resource's `stop` can't report a failure. [Lifespan events](../advanced/events.md)
- `stop` runs only on a graceful shutdown, which `serve_with_shutdown` gives. `serve` runs until the process is killed, where uvicorn shuts down gracefully on Ctrl+C by default. [Server settings](../advanced/server-settings.md#stopping-gracefully)
- A background task added through a copy of `BackgroundTasks` kept after the response is ready is dropped without running. [Background tasks](../tutorial/background-tasks.md)
- A response's background tasks have 5 minutes in all by default, where Starlette waits for them however long they take, and a connection runs the tasks of at most 16 responses at once, holding its next request back until one ends, where uvicorn takes the next request with no bound on the tasks left running. A task that never ends would otherwise hold its connection forever, and a client could pile up tasks on one connection. `Server::with_background_task_timeout` and `Server::with_background_task_limit` change them. [Server settings](../advanced/server-settings.md#background-tasks)

## The server

- There is no TLS, uvicorn's `--ssl-keyfile`, and no Unix sockets, `--uds`; HTTPS is done by a gateway in front. Like uvicorn, the server speaks only HTTP/1.1. [Server settings](../advanced/server-settings.md), [HTTPS](../deployment/https.md)
- A request body is limited to 2 MiB by default, answered with 413, where uvicorn sets no limit; `Server::with_body_limit` changes it, and a route or router can set its own with `body_limit`, which neither FastAPI nor Starlette has, so an upload route can take more than the rest of the app. [Request files](../tutorial/request-files.md#size-limit)
- The server serves at most 10,000 connections at once by default, where uvicorn's `--limit-concurrency` is off unless given, and at the limit it stops accepting until one closes, rather than answering 503: a client past the limit waits instead of being refused, and an extra connection costs the server nothing. `Server::with_connection_limit` changes it. [Server settings](../advanced/server-settings.md#connections)
- A connection that takes more than 30 seconds to send its headers is closed, which uvicorn leaves to its keep-alive timeout of 5 seconds, also Thermite's between requests. A body slower than 30 seconds is answered with 408, and an app slower than 60 seconds is stopped and answered with 503, where uvicorn waits for both without limit. [Server settings](../advanced/server-settings.md#requests)
- A request's head is limited to 64 KiB, answered with 431, a setting of the server rather than a property of the HTTP parser chosen, as uvicorn's is (16 KiB with h11); hyper alone would allow about 400 KiB. Headers larger than that, such as many large cookies, need `Server::with_head_size_limit`.
- There is no `--workers`, since one process uses every core, nor `--reload`. [Threads and workers](../deployment/server-workers.md)
- The access log goes through `tracing` and stays silent until the program installs a subscriber, where uvicorn's prints by default. Each line also says how long the response took, which uvicorn's doesn't; for a streamed response, up to its head.

## The docs

- A handler's doc comment is its description as a docstring is in FastAPI, but nothing cuts it short as a `\f` does a docstring; `description = "..."` replaces it. A handler is marked deprecated with Rust's `#[deprecated]`, not a `deprecated` setting. [Route settings in the docs](../tutorial/path-operation-configuration.md)
- A tag described twice with `App::tag` is listed once, the second replacing the first, where FastAPI lists both entries of `openapi_tags`. [Metadata and docs URLs](../tutorial/metadata.md#metadata-for-tags)
- The docs list some answers FastAPI leaves out, read from the types: the 413 and 415 of every route reading a body, and the 401 of a route needing credentials.

## Testing

- `TestClient` is async: `TestClient::start(app).await?`, and `client.stop().await` at the end. [Testing](../tutorial/testing.md)
- `with TestClient(app) as client:` is `client.run(async |client| { ... }).await`, which stops the app even when an assertion fails. [Testing](../tutorial/testing.md#run)
- Requests go to `https://testserver`, where FastAPI's go to `http://testserver`, so cookies, `Secure` by default, come back as they would in production. `with_base_url("http://testserver")` makes them plain. [Testing](../tutorial/testing.md)
- The cookie jar follows RFC 6265 where Python's `http.cookiejar` doesn't: a cookie with `Domain=testserver` is sent back to `testserver`, a `Path` that doesn't start with `/` is replaced by the default rather than kept, and an unreadable `Max-Age` is ignored rather than dropping the cookie. There is no public suffix list. `client.cookie(name)` gives the one set last when several share the name, where httpx raises `CookieConflict`.
- Following redirects is turned off per request, with `.follow_redirects(false)`, not for the whole client, and a response doesn't keep the `history` of the redirects before it.
