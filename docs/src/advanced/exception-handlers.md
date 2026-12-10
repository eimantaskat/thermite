# Exception handlers

[Handling errors](../tutorial/handling-errors.md) adds a handler for an error of your own and one that reshapes the 422.
This page replaces how every `HttpError` is answered, and says which errors reach a handler and which don't.

```rust
{{#include ../../../docs_src/src/bin/exception_handlers.rs:imports}}
```

## Replacing the HttpError handler

```rust
{{#include ../../../docs_src/src/bin/exception_handlers.rs:handler}}
```

FastAPI's example answers every `HTTPException` in plain text, by registering a handler for Starlette's `HTTPException`.
This is the same: the handler gets the request and the `HttpError`, as FastAPI's gets `(request, exc)`, and builds the response from the error's status and detail.
The request is a [`RequestInfo`](using-request-directly.md), with the method, path, headers and client of the request that failed; this handler doesn't need it, so it names it `_`.

The detail is a JSON `Value`, so a text detail is taken as it is with `as_str()`, and any other value is written as JSON.
`extend` copies the error's headers onto the response, which matters for errors that carry one, such as the `Allow` of a 405 or the `WWW-Authenticate` of a 401.

```rust
{{#include ../../../docs_src/src/bin/exception_handlers.rs:app}}
```

`exception_handler` takes any function from `&RequestInfo` and `&E` to a response, a named `fn` as here or a closure as in the tutorial.
The type of `E` comes from the function's second argument, so this one handles `HttpError` and nothing else.
A closure writes out the types of both arguments, `|request: &RequestInfo, error: &HttpError|`, since the compiler can't tell them from anything else.
A handler can also be `async`, as the next section shows.

`/items/3` now answers a 418 in plain text:

```text
content-type: text/plain; charset=utf-8

Nope! I don't like 3.
```

Without the handler it would answer `{"detail":"Nope! I don't like 3."}`.

`cargo run -p docs_src --bin exception_handlers` runs this page's app, and `main` is the same as in [First steps](../tutorial/first-steps.md).

## Async handlers

A handler that has to wait on something, such as a database or a queue, is an `async fn`, or an `async` closure:

```rust
{{#include ../../../docs_src/src/bin/exception_handlers_async.rs:imports}}

{{#include ../../../docs_src/src/bin/exception_handlers_async.rs:handler}}
```

`recorded_http_error` writes each failure down before answering as the app does by default, which the next section explains.
`FAILURES` stands for what a real app would await, such as a database: a list shared by every request, behind `tokio::sync::Mutex`, whose `lock().await` waits for its turn without blocking the thread.
Its future borrows the request and the error, and it holds no lock of the standard library's across an `.await`, so it is `Send`, which a handler's future has to be, since the next request may run it on another thread.

`/items/3` answers `{"detail":"Nope! I don't like 3."}` as before, and `FAILURES` holds `/items/3 418 I'm a teapot`.
`cargo run -p docs_src --bin exception_handlers_async` runs this app.

## Reusing the default handlers

FastAPI's `fastapi.exception_handlers` holds the handlers it answers with by default, so a handler of your own can do something first, then answer as they do.
`thermite::exception_handlers` holds the same two:

```rust
{{#include ../../../docs_src/src/bin/exception_handlers_reuse.rs:imports}}

{{#include ../../../docs_src/src/bin/exception_handlers_reuse.rs:reuse}}
```

`exception_handlers::http_error` answers `{"detail": ...}` with the error's status and headers, and `exception_handlers::request_validation_error` answers the 422, as the app does without a handler.
They take the same two arguments as any handler, so `.exception_handler(exception_handlers::http_error)` is a handler too.
Here each one logs through `tracing` first, where FastAPI's example prints, along with the path of the request that failed.
This app serves the same `read_item`; `cargo run -p docs_src --bin exception_handlers_reuse` runs it.

## An error page from a file

A handler may answer with a [`FileResponse`](custom-response.md#files), such as an HTML page kept beside the app:

```rust
{{#include ../../../docs_src/src/bin/exception_handlers_page.rs:imports}}

{{#include ../../../docs_src/src/bin/exception_handlers_page.rs:handler}}
```

An unknown path now answers the page with its 404, and every other `HttpError` the default `{"detail": ...}`.
The file is sent for the request that failed, as a route's would be, so a `HEAD` request gets its headers only; a range is answered only with a 200, so an error page goes whole.
A path that doesn't exist answers a plain-text 500 and is logged, and its `FileError` isn't handed to the handlers again, so a handler that fails on its own page can't call itself in a loop.
A `FileResponse` that a rejection from an extractor or a dependency answers with is sent the same way, while one a middleware returns answers a 500 with an error naming the file, as [Custom responses](custom-response.md#files) explains.
The path is relative to where the program runs, so the app is run from `docs_src`, which holds `pages/not-found.html`: `cd docs_src` and `cargo run --bin exception_handlers_page`.

```rust
{{#include ../../../docs_src/src/bin/exception_handlers_page.rs:test}}
```

## Which errors reach a handler

A handler sees an error that ends up in a response:

- an `Err` a route handler returns, as an `HttpError`, an error type deriving `IntoResponse`, or a `thermite::Error` wrapping any error;
- a rejection from an extractor or a dependency, such as the `RequestValidationError` of a 422, or the 401 of a [security scheme](../tutorial/security.md), which is an `HttpError`;
- the router's 400 and 413 for a query string, form or file past [its limits](defaults-and-limits.md#forms-and-files), which are `HttpError`s;
- the router's 404 for an unknown path and 405 for a known path with another method, which are `HttpError`s, so `/users` answers `Not Found` and `DELETE /items/1` answers `Method Not Allowed` here, both in plain text;
- a [WebSocket](websockets.md) handshake refused by a dependency or by `deny`.

It doesn't see:

- a panic, which answers a plain-text 500 `Internal Server Error`, as an exception does when it reaches Starlette's outermost middleware;
- the 413 of a whole body over the server's limit, which the server answers before the app sees the request;
- what a middleware answers by itself, since handlers run inside the middleware, which then see the replaced response, as in Starlette.

A handler is picked by the exact type of the error.
For a type with two handlers, the one added last is used, as in FastAPI.
An error no handler takes keeps its own answer: its status and detail for an `HttpError`, and a plain-text 500 for any other, which the app also logs through `tracing`.

## In the docs

The docs list the errors a route's types declare, such as the 422, with their default bodies.
Only a handler for `RequestValidationError` changes what the docs show, as the tutorial explains, since it is the one error every route that reads input can raise.
A handler for `HttpError` leaves the docs as they were, so here they still describe a 422 as JSON, which this handler doesn't change, and list no 418.
So does a handler for an error type deriving [`IntoResponse`](../tutorial/handling-errors.md#errors-with-their-statuses): the docs keep listing its statuses with a `{"detail": ...}` body.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/exception_handlers.rs:test}}
```
