# Defaults and limits

Thermite starts closed and bounded.
Every resource a request can make the server spend has a limit, a named setting with a finite default or a fixed value: the bytes it reads, the time it waits, the parts it keeps.
Every setting that matters for security starts at its safe value, such as cookies `Secure` and `HttpOnly`, no CORS origin, no trusted proxy and no docs pages, and is opened explicitly.
Input that is malformed, ambiguous or unexpected is refused rather than guessed at, and one kind of refusal answers one status wherever it happens.
This page lists the limits in one place, with the default, the setting that changes it and what a client gets when it goes past it.
A setting is changed explicitly, and one that can't be honoured is an error when the server starts, never adjusted quietly: a timeout of more than 365 days, or of zero for any but the shutdown's, makes `serve` return `ServerError::TimeoutOutOfRange`, and a connection or background task limit of 0 `ServerError::LimitOutOfRange`.
`TestClient::with_request_timeout`, `TestClient::with_body_read_timeout` and `TestClient::with_background_task_timeout` refuse the same timeouts as they are set, returning the same error, and `RequestIds::with_max_incoming_length` refuses a length outside 1 to 256 as it is set.
The connection and background task limits and the timeouts but the shutdown's take `None` to turn them off; the size and count limits always hold.
The WebSocket timeouts follow the same rule when a route, router or app is set up, refused with `RouteError::WebSocketTimeoutOutOfRange`, and so does a route's or router's body read timeout, refused with `RouteError::BodyReadTimeoutOutOfRange`.

Each exact limit that counts something, bytes or items, is tested at the limit and one past it.

## Connections

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Connections served at once, with their background tasks and WebSockets | 10,000 | [`Server::with_connection_limit`](server-settings.md#connections) | No more are accepted until one closes |
| Time from a connection opening, or a later request's first byte, to its headers being in | 30 s | [`Server::with_header_read_timeout`](server-settings.md#connections) | The connection is closed |
| Time a keep-alive connection waits for its next request | 5 s | [`Server::with_keep_alive_timeout`](server-settings.md#connections) | The connection is closed |
| Time a response waits for the client to take any of it | 30 s | [`Server::with_write_timeout`](server-settings.md#connections) | The connection is closed and the response cut short |
| Responses whose [background tasks](../tutorial/background-tasks.md) run at once on a connection | 16 | [`Server::with_background_task_limit`](server-settings.md#background-tasks) | The next request on the connection waits, before its body is read, until one of them has ended |
| Time a response's background tasks run, in all | 5 min | [`Server::with_background_task_timeout`](server-settings.md#background-tasks), `TestClient::with_background_task_timeout` (with `test-client`) | The task running is dropped and those after it skipped, with a warning |
| Time a connection the server closes goes on reading what the client still sends | 2 s | [`Server::with_linger_timeout`](server-settings.md#closing-a-connection) | The connection is closed, which resets it if the client is still sending |
| Bytes a connection the server closes reads and discards meanwhile | 1 MiB | [`Server::with_linger_limit`](server-settings.md#closing-a-connection) | The connection is closed, which resets it if the client is still sending |
| Time a graceful shutdown waits | 30 s | [`Server::with_shutdown_timeout`](server-settings.md) | What hasn't finished is dropped |

## Requests

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Size of a request's head, its request line and headers | 64 KiB | [`Server::with_head_size_limit`](server-settings.md#requests), at least 8 KiB | 431 `Request Header Fields Too Large` |
| Request target, the path with its query | 65,534 bytes | Fixed, hyper's | 414 `URI Too Long`, when the head size limit is above about 66 KiB; at the default the head is too large first |
| Name and value pairs in a query string | 1,000 | [`InputLimits::with_query_parameter_limit`](#forms-and-files) | 400 `Too many query parameters. Maximum number of query parameters is 1000.` |
| Headers in a request | 100 | Fixed, hyper's | 431 `Request Header Fields Too Large` |
| Body size | 2 MiB | [`Server::with_body_limit`](server-settings.md#requests), `TestClient::with_body_limit` (with `test-client`); for a route, `body_limit` | 413 `{"detail":"Content Too Large"}` |
| Time from the headers being in to the whole body | 30 s | [`Server::with_body_read_timeout`](server-settings.md#requests), `TestClient::with_body_read_timeout` (with `test-client`); for a route, `body_read_timeout` | 408 `{"detail":"Request Timeout"}`, and the connection is closed |
| Length of an incoming [request ID](server-settings.md#request-ids) that is kept, once trusted | 64 bytes | `RequestIds::with_max_incoming_length`, 1 to 256 bytes | The ID is replaced by a new one, and the request answered |
| Time from the body being in, or a multipart form read as it arrives having ended, to the response's status and headers | 60 s | [`Server::with_request_timeout`](server-settings.md#requests), `TestClient::with_request_timeout` (with `test-client`) | 503 `{"detail":"Service Unavailable"}`, and the app's work on it is dropped |

The body limit counts bytes as they arrive, so it holds for a body without a `Content-Length` too.
A route or router can set its own with `body_limit`, larger or smaller than the server's, since the server learns the route before it reads the body; a WebSocket route reads no body, so it takes none.
A route or router can set its own body read timeout with `body_read_timeout` too, longer or shorter than the server's, or `None` for none, and a WebSocket route takes none either.
The server picks the limit and the timeout by the path as the request arrived; when a [middleware](middleware.md#what-a-middleware-can-do) changes the path, the route the router then picks holds the body to its own limit too, or to the server's when it has none, so the smaller applies.
The query string is counted only by a route that has a query parameter, and before its body is read; an empty pair, as in `a=1&&b=2`, isn't counted.
An API key in the query is found without the limit, since only its own value is kept.
The request timeout and the background task timeout hold under the in-process `TestClient` too, set on it as on the server.
A test request's body is all there at once, so there the body read timeout, the server's or the route's, only marks when the request timeout starts for a multipart form nothing reads.
The connection, head and background task limits and the other timeouts hold only on a real server: `TestClient` has no connections, answers each request as if on a connection of its own and is handed whole requests.

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Depth of nested arrays and objects in a JSON body | 127 | Fixed, serde_json's | 422 `json_invalid` |
| Body size from which it is parsed on a blocking thread, so other requests don't wait for it | 64 KiB | Fixed | Nothing is refused |

## Forms and files

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Fields that aren't files, in an urlencoded or multipart body | 1,000 | `InputLimits::with_form_field_limit` | 400 `Too many fields. Maximum number of fields is 1000.` |
| Files in a multipart body | 1,000 | `InputLimits::with_file_limit` | 400 `Too many files. Maximum number of files is 1000.` |
| Size of a field that isn't a file, its value once decoded in an urlencoded body | 1 MiB | `InputLimits::with_field_size_limit` | 413 `Part exceeded maximum size of 1024KB.` |
| Size of a file | 1 MiB | `InputLimits::with_file_size_limit` | 413 `File exceeded maximum size of 1024KB.` |
| Bytes of a multipart form's files held in memory, all of them together | 1 MiB | `InputLimits::with_file_memory_limit` | A file is written to a temporary file; a file sent to a route that takes none answers 413 `Files exceeded maximum size in memory of 1024KB.` |
| Bytes of a multipart body read before a part's content: the preamble, or a part's boundary line and headers | 16 KiB | `InputLimits::with_part_header_size_limit` | 413 `Part headers exceeded maximum size of 16KB.` |
| Bytes of uploads kept on disk by all requests together | 1 GiB | `App::upload_disk_limit` | 503 `{"detail":"Service Unavailable"}`, as is a disk that is full |
| Where uploads past the memory limit are kept | The system's temporary directory | `App::upload_directory` | The app doesn't start when a route takes files and the directory can't hold them |

`App::input_limits` sets these for every route, and the query string's above; a route or router sets its own with `input_limits`, each limit on its own: the route's comes first, then the innermost router's that sets it, then the app's, then the default, as the body limit's does. [`TestClient`](../tutorial/testing.md) holds an app to them as the server does.
Every count and size limit of a form is worded the same way, multipart or urlencoded.
A body, field, file or part past its size limit answers 413, as the body limit does, so these refusals for size share one status, while a URL too long answers 414, headers too large 431 and a count past its limit 400; a size that isn't whole kibibytes is written in bytes.
A file is also bounded by the body limit, so a larger file needs both raised, for the route that takes it, as [Request files](../tutorial/request-files.md#size-limit) shows.
A multipart form is read as it arrives, so each size is checked as its bytes come in; the memory limit holds for each request, and the disk limit for all of them. The files of one request share one temporary file, which counts whole until the last of them is dropped, as [Large files](../tutorial/request-files.md#large-files) explains.
`None` turns the memory or the disk limit off.
A form's text fields don't count against the memory limit: as in an urlencoded form, the field count and size limits bound them.
Multipart bodies, the file limits and the upload settings come with the `multipart` feature; without them the file limits don't exist, as [Cargo features](features.md) explains.

## Validation errors

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Errors a 422 lists | 100 | `InputLimits::with_error_limit` | Validation stops, and only the first errors found are listed |
| Size of the `input` echoed for one error, in bytes of JSON | 1 KiB | `InputLimits::with_error_input_size_limit` | The input is cut to fit |
| Size of the `loc` of one error, in bytes of JSON | 1 KiB | `InputLimits::with_error_location_size_limit` | The keys the client sent are cut to fit |

These are input limits, set for the app, a router or a route as the form limits are.
They only shorten a [422](../tutorial/handling-errors.md#the-422-body): a request that fails validation always answers 422, even with an error limit of 0, which lists no errors.
The errors kept are the first found, in the order they are listed: the parameters before the body, and a body's fields in the order its model declares them.
A cut `input` keeps its type: a string ends at the last whole character that fits, and an array or object keeps its items or members while they fit, the last one cut too; a number, boolean or `null` that doesn't fit is echoed as `null`.
Nothing marks a list or an input as cut.
A `loc` past its limit has the keys the client sent cut, a map's keys and the names of fields or query parameters the route doesn't have: the longest first, each to the same length, at the last whole character that fits, so a long key repeated under many errors takes no more room in each than the limit. The source, such as `body`, the names the route declares and the indexes are kept whole. A `json_invalid` error for a repeated key names the key cut to the same limit.
A field declared as a password, with `Schema::password()` as the login forms' `password` and `client_secret` are, is echoed as `"**********"` wherever it appears, in the whole object a missing field's error echoes too, before the input is measured. A list, map or model sent in another shape is echoed as `"**********"` whole when it would hold a password.
These two rules bound what an invalid request can make the server send back, and a field declared as a password never reaches a log or a browser through a 422.

## Rate limits

With the `rate-limit` feature, a [`RateLimit`](rate-limiting.md) has these:

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Requests per period from one client | None; given to `RateLimit::builder(count, period)`, a count of at least 1 and a period from 1 ns to 365 days, at least 1 ns for each request | `RateLimit::builder` | 429 `{"detail":"Too Many Requests"}` with `Retry-After`, in whole seconds rounded up, at least 1 |
| Requests one client sends at once | The count | `RateLimitBuilder::burst`, at least 1, earned back within 365 days | 429, as above |
| Clients counted at once, keys a handler charges included | 100,000 | `RateLimitBuilder::max_clients`; `None` turns the cap off | A new client gets 503 `{"detail":"Service Unavailable"}` with `Retry-After`, the earliest time room may free up; a handler checking or charging a new key gets `RateLimited::Full`, which `?` answers the same |

A setting out of range makes `RateLimitBuilder::build` return an `InvalidRateLimit`.
A request the limit can't find a key for, when the key function returns `None` or a request through a Unix socket has no address, is answered with 500.

## Static files

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Ranges in a `Range` header | 100 | Fixed | The whole file, as a 200 |

## WebSockets

These come with the `websocket` feature, as the WebSocket routes do.

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Size of a message or a frame from the client | 1 MiB | `WebSocketLimits::with_message_size_limit` | The connection is closed with 1009 |
| Time between pings | 20 s | `WebSocketLimits::with_ping_interval` | A ping is sent |
| Time the client takes to answer a ping, or to take a message the server sends | 20 s | `WebSocketLimits::with_ping_timeout` | The connection is dropped without a close frame, and the handler reads 1006 |
| Time without a message from the client | 5 minutes | `WebSocketLimits::with_idle_timeout` | The connection is closed with 1001 |
| Messages read ahead of the handler | 1 | Fixed | Nothing more is read, and the client isn't timed, until the handler takes it |
| Time a message read from the client waits for the handler to take it | 5 minutes | `WebSocketLimits::with_unread_timeout` | The connection is closed with 1011 |
| Close reason | 123 bytes | Fixed, by the protocol | Cut at the last whole character that fits |
| Time a close waits for the client's answer | 5 s | Fixed | The connection is dropped |

`App::websocket_limits` sets these for every WebSocket route, and a route or router sets its own with `websocket_limits`, each limit on its own, as the input limits are; the [WebSockets](websockets.md#message-size-pings-and-idle-clients) page has an example.
The idle and unread timeouts keep a client that only answers pings, or a handler that never receives, from holding a connection for good.
They hold under the in-process [`TestClient`](../tutorial/testing.md) too, which answers pings only while it reads.

## Other defaults

| What | Default | Setting |
| --- | --- | --- |
| Quiet time before a [server-sent events](server-sent-events.md) stream sends a `: ping` | 15 s | Fixed |
| How long a browser may cache a [CORS](../tutorial/cors.md) preflight | 600 s | `CorsMiddlewareBuilder::max_age` |
| Smallest response [`GZipMiddleware`](middleware.md) compresses | 500 bytes | `GZipMiddleware::minimum_size` |
| Smallest response compressed on a blocking thread | 128 KiB | `GZipMiddleware::thread_minimum_size` |
| Whether a [Unix socket](server-settings.md#a-unix-socket)'s path may already hold a file, a stale socket included | No; `Server::bind_unix` fails with `ServerError::Bind` | Fixed |
| Permissions of a Unix socket's file | `0o600`, only the app's own user connects | `Server::bind_unix_with_permissions`; a mode past `0o777` is refused |
| Whether the forwarded headers of a peer on a Unix socket are believed | No, not even with `TrustedProxies::any()`, which makes serving on a socket fail | `TrustedProxies::with_unix_socket` |
| Attributes of a [cookie](response-parts.md#cookies) | `Secure`, `HttpOnly`, `SameSite=lax`, `Path=/` | `SetCookie::secure`, `http_only`, `same_site`, `path`, `without_path` |
| Whether [static files](../tutorial/static-files.md#hidden-files) whose name starts with a dot are served | No, a 404; `.well-known` at the top of the directory is | `StaticFiles::serve_hidden_files` |
| `X-Content-Type-Options` on a static file or a `FileResponse`, and on their 400 and 416 range refusals | `nosniff` | Fixed |
| Headers [`SecurityHeadersMiddleware`](middleware.md#the-middleware-thermite-provides) adds, when a response doesn't have them | `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Content-Security-Policy: default-src 'none'; base-uri 'none'; form-action 'none'` | `SecurityHeadersMiddleware::content_type_options`, `frame_options`, `referrer_policy`, `content_security_policy` |
| `Strict-Transport-Security` [`HttpsRedirectMiddleware`](middleware.md#the-middleware-thermite-provides) sends on what it lets through over `https` or `wss` | None | `HttpsRedirectMiddleware::hsts`; `preload` needs a max-age of a year or more and `includeSubDomains` |
| Pages a browser may open a [WebSocket](websockets.md#which-pages-may-connect) from | The same origin; a handshake without `Origin` passes | `App::websocket_origins`, `Router::websocket_origins`, `Route::websocket_origins` |
| Whether the [OpenAPI document and docs pages](../tutorial/metadata.md#docs-urls) are served | No; `DocsPaths::new()` serves the document at `/openapi.json` and no page | `App::docs`, `DocsPaths::openapi`, `swagger_ui` and `redoc` (with `openapi`, the pages with `docs-ui`) |
| `Content-Security-Policy` of the docs pages | `default-src 'self'; object-src 'none'; base-uri 'none'`, with `img-src 'self' data:` on Swagger UI and ReDoc; on Swagger UI `connect-src 'self'` and the origins its document names; on ReDoc `style-src 'self'` and the hashes of its two `<style>` contents, and `worker-src 'self' blob:` for its search | Fixed (with `docs-ui`) |
| `Cache-Control` of the docs pages' files | `public, max-age=31536000, immutable` for a file whose name carries its hash, `no-cache` for the licenses; each has an `ETag` and answers 304 to an `If-None-Match` naming it | Fixed (with `docs-ui`) |
| Whether requests get an [ID](server-settings.md#request-ids) | No | `Server::with_request_ids`, `TestClient::with_request_ids` (with `test-client`) |
| Whether the ID a request brings is kept | No, a new one is made | `RequestIds::trust_incoming`; only one from a trusted proxy, of safe characters within the length limit, sent once; trusting incoming IDs with no trusted proxy makes `serve` fail with `ServerError::IncomingRequestIdsUntrusted` |
| Header a request ID is read from and echoed in | `x-request-id` | `RequestIds::with_header`; a header that already means something to a client, a proxy or the server is refused |
| Where the [test client](../tutorial/testing.md) sends requests | `https://testserver` | `TestClient::with_base_url` (with `test-client`) |
| Redirects the [test client](../tutorial/testing.md#cookies-and-redirects) follows in a row | 20 | `TestClient::with_max_redirects` (with `test-client`), 0 to 100, a larger count `MaxRedirectsOutOfRange`; past it, `TestRequestError::TooManyRedirects` |
| Size of a WebSocket message the test client reads from the app | 64 MiB, in frames of up to 16 MiB | Fixed (with `test-client` and `websocket`), tungstenite's; past it the connection closes with 1009 |

## Not bounded yet

These have no limit of their own yet:

- the time a client takes to read a response, as long as it keeps taking some of it within the write timeout: a client reading a byte at a time keeps its connection, bounded only by the connection limit;
- the head of a request sent in the same packet as the one before it, or while that one was answered, which waits on the keep-alive timeout rather than the header read timeout.

## One answer for each kind of refusal

The same kind of refusal answers the same status wherever it happens:

| Status | When |
| --- | --- |
| 400 | The request is malformed: a body that fails while it is read, a second `Cookie`, `Authorization`, `Content-Type` or `Host` header, a request target holding a raw byte that isn't ASCII, a path with an invalid percent escape or invalid UTF-8 once decoded, the same in the query of a route that reads it or in an urlencoded form, a multipart text field that isn't UTF-8, a multipart body without a boundary, with a part that has no name or that can't otherwise be read, a `Range` header that can't be read, more query parameters, form fields or files than their limits on an HTTP route, a `Host` header `TrustedHostMiddleware` doesn't allow, or one `HttpsRedirectMiddleware` doesn't list on a plain request, a CORS preflight for an origin, method or header that isn't allowed, a WebSocket handshake with a missing or wrong version or key, or an `Origin` header that isn't an origin or is sent twice, or without a valid `Host` header to check the same origin against |
| 401 | A [security scheme](../tutorial/security.md) finds no credentials, or finds them sent more than once, or a static file can't be read for lack of permission |
| 403 | A WebSocket handshake is refused, its `Origin` not allowed, its parameters failing validation or its query past the query parameter limit or not decoding included; a handshake that is malformed before its route is known, such as a path that doesn't decode, answers 400 |
| 404, 405 | No route or file has the path, or none with it has the method; a static mount answers only GET and HEAD, and a hidden file answers 404 |
| 408 | The body is slower to arrive than the body read timeout |
| 413 | The body, a multipart field, a file or a part's headers are larger than their limit, or a form's files hold more in memory than their limit where nothing can go to disk |
| 414 | The request target is longer than the limit |
| 415 | A body is sent without a `Content-Type`, or under one the route doesn't read: JSON (`application/json` or `+json`, in UTF-8) for a JSON body, urlencoded (in UTF-8), or multipart with the `multipart` feature, for a form; `{"detail": "Unsupported Media Type. Expected application/json."}` names what the route reads |
| 416 | A range starts past the end of a static file |
| 422 | A parameter or body of an HTTP route is invalid, in the `{"detail": [...]}` shape of [Handling errors](../tutorial/handling-errors.md#the-422-body), a body that isn't JSON, a JSON object repeating a key, a single value sent more than once, and a field or query parameter its model doesn't have included |
| 429 | A client sent more requests than a [rate limit](rate-limiting.md) allows, or a handler's check or charge of a limit was refused, with `Retry-After` |
| 431 | The headers are more or larger than the limit |
| 503 | The app is slower to answer than the request timeout, an upload would take the uploads on disk past their limit, or the disk is full, or a rate limit counts as many clients as it may and a new one sends a request or is checked or charged, with `Retry-After` |

An empty body is no body whatever its `Content-Type`: a JSON body is missing (422), and a form is empty.
A body cut short by the client closing its side of the connection normally is malformed, and answered 400. One cut short by the client resetting the connection, including while the request waits for a background task place, is answered with nothing, and the access log shows the request without a status.

Every 400 the app sends has a body of `{"detail": "..."}` saying what was refused, as `{"detail":"Too many fields. Maximum number of fields is 1000."}` or `{"detail":"Bad Request"}` for a body that fails while it is read, except those of the middleware and of a static file's `Range`, which answer in plain text, and those refusing a WebSocket handshake's version, key or `Origin`, which have no body.
The second header, the path's encoding and a target that isn't ASCII are checked before the route is looked up, so they answer 400 for any path, even one no route has.
A request whose head can't be parsed at all, such as one whose target holds a byte that isn't valid UTF-8 or a control character, is refused by the HTTP parser before the app sees it, with an empty 400 that no middleware sees.

## A value given twice

A list parameter, such as `tags: Vec<String>`, takes every value of its name.
A single value given more than once is refused wherever it is, rather than one of them picked:

| Where | Answer |
| --- | --- |
| Query, header or cookie parameter, urlencoded or multipart form field | 422 `multiple_values`, with every value sent as its `input`, even an empty one |
| A key of a JSON object in the body | 422 `json_invalid`, at the repeated key, with `duplicate key` as its `error` |
| A second `Cookie`, `Authorization`, `Content-Type` or `Host` header | 400, on any request the router answers, before the route is looked up |
| An API key in the query, a header or a cookie | 401, even for an optional scheme |
| A trusted [request ID](server-settings.md#request-ids) header | Neither is kept; the request gets a new ID and is answered, since the ID only labels its logs |

Picking one of the values would hide a client's mistake, and two parts of a stack picking differently could slip a value past a check, so a value given twice is refused wherever it appears.

A browser sends one `Cookie` header. A proxy that turns an HTTP/2 request into HTTP/1.1 has to join HTTP/2's separate cookie fields into one; one that passes them on as separate headers gets a 400 for every request with more than one cookie.
