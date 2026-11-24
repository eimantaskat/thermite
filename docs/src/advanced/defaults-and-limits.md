# Defaults and limits

Every resource a request can make the server spend has a limit: the bytes it reads, the time it waits, the parts it keeps.
This page lists them all in one place, with the default, the setting that changes it and what a client gets when it goes past it.
A setting is changed explicitly, and one that can't be honoured is an error when the server starts, never adjusted quietly: a header read timeout of more than 365 days makes `serve` return `ServerError::TimeoutTooLong`.

Each exact limit that counts something, bytes or items, is tested at the limit and one past it.

## Requests

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Body size | 2 MiB | [`Server::with_body_limit`](server-settings.md), `TestClient::with_body_limit` | 413 `{"detail":"Content Too Large"}` |
| Time to send a request's headers, and to keep an idle connection open | 30 s | [`Server::with_header_read_timeout`](server-settings.md), `None` to turn it off | The connection is closed |
| Request target, the path with its query | 65,534 bytes | Fixed | 414 `URI Too Long` |
| Headers in a request | 100 | Fixed | 431 `Request Header Fields Too Large` |
| Size of a request's head | About 400 KiB | Fixed | 431, or the connection is closed |
| Time a graceful shutdown waits | 30 s | [`Server::with_shutdown_timeout`](server-settings.md) | What hasn't finished is dropped |

The body limit counts bytes as they arrive, so it holds for a body without a `Content-Length` too.
The fixed limits and the header read timeout are hyper's, the HTTP library under the server, so they hold on a real server and not under the in-process `TestClient`.
The head size is approximate, since hyper checks it as the bytes arrive.

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Depth of nested arrays and objects in a JSON body | 127 | Fixed, serde_json's | 422 `json_invalid` |
| Body size from which it is parsed on a blocking thread, so other requests don't wait for it | 64 KiB | Fixed | Nothing is refused |

## Forms and files

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Files in a multipart body | 1,000 | Fixed | 400 `Too many files. Maximum number of files is 1000.` |
| Fields in a multipart body | 1,000 | Fixed | 400 `Too many fields. Maximum number of fields is 1000.` |
| Size of a multipart field that isn't a file | 1 MiB | Fixed | 400 `Part exceeded maximum size of 1024KB.` |
| Size of a file | The body limit | `Server::with_body_limit` | 413 |

These are Starlette's limits and messages.
Pairs in an urlencoded form or a query string are bounded by the body limit and the request target only.

## Static files

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Ranges in a `Range` header | 100 | Fixed | The whole file, as a 200 |

## WebSockets

| Limit | Default | Setting | Past it |
| --- | --- | --- | --- |
| Size of a message or a frame | 16 MiB | Fixed | The connection is closed with 1009 |
| Close reason | 123 bytes | Fixed, by the protocol | Cut at the last whole character that fits |
| Time a close waits for the client's answer | 5 s | Fixed | The connection is dropped |

## Other defaults

| What | Default | Setting |
| --- | --- | --- |
| Quiet time before a [server-sent events](server-sent-events.md) stream sends a `: ping` | 15 s | Fixed |
| How long a browser may cache a [CORS](../tutorial/cors.md) preflight | 600 s | `CorsMiddlewareBuilder::max_age` |
| Smallest response [`GZipMiddleware`](middleware.md) compresses | 500 bytes | `GZipMiddleware::minimum_size` |
| Smallest response compressed on a blocking thread | 128 KiB | `GZipMiddleware::thread_minimum_size` |
| Redirects the [test client](../tutorial/testing.md) follows in a row | 20 | Fixed; past it, `TestRequestError::TooManyRedirects` |

## Not bounded yet

These have no limit of their own yet:

- connections open at once, uvicorn's `--limit-concurrency`;
- the time a client takes to send a body once its headers are in, or a whole request;
- how long a WebSocket may stay quiet, since there are no pings;
- background tasks waiting to run on a connection.

## One answer for each kind of refusal

The same kind of refusal answers the same status wherever it happens:

| Status | When |
| --- | --- |
| 400 | The request is malformed: a body that fails while it is read, a multipart body or `Range` header that can't be read, a `Host` header `TrustedHostMiddleware` doesn't allow, a CORS preflight for an origin, method or header that isn't allowed, a WebSocket handshake with a missing or wrong version or key |
| 401 | A [security scheme](../tutorial/security.md) finds no credentials, or a static file can't be read for lack of permission, as in Starlette |
| 403 | A WebSocket handshake is refused, its parameters failing validation included, as uvicorn answers |
| 404, 405 | No route or file has the path, or none with it has the method; a static mount answers only GET and HEAD |
| 413 | The body is larger than the limit |
| 414 | The request target is longer than the limit |
| 416 | A range starts past the end of a static file |
| 422 | A parameter or body of an HTTP route is invalid, in FastAPI's `{"detail": [...]}` shape, a body that isn't JSON included |
| 431 | The headers are more or larger than the limit |

A body sent under a media type the route doesn't read answers 422 rather than 415, as in FastAPI: a JSON route validates it as text, and a form route reads it as an empty form.

## A value given twice

A list parameter, such as `tags: Vec<String>`, takes every value of its name.
A single value given more than once is read differently today, depending on where it is:

| Where | Which one counts |
| --- | --- |
| Query parameter, urlencoded or multipart form field, API key in the query | The last |
| Header parameter, API key in a header, `Authorization` | The first header |
| Cookie parameter, API key in a cookie | Only the first `Cookie` header is read, and in it the last cookie of the name |

These follow Starlette.
