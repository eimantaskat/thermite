# Handling errors

Python raises an exception to stop a handler and answer with an error.
Rust has no exceptions: a function that can fail returns a `Result`, either `Ok(value)` or `Err(error)`, and the caller decides what to do with the error.
A handler that can fail returns a `Result` too, and Thermite answers with whichever side it gets.

## HttpError

`HttpError` is the counterpart of FastAPI's `HTTPException`:

```rust
{{#include ../../../docs_src/src/bin/handling_errors.rs:imports}}

{{#include ../../../docs_src/src/bin/handling_errors.rs:not_found}}
```

`/items/foo` answers `{"item":"The Foo Wrestlers"}`, and `/items/bar` answers 404 with:

```json
{"detail":"Item not found"}
```

The detail can be any JSON value, as in FastAPI: anything that converts into a `thermite::Value`, such as a string or a `Value` holding an object.

`cargo run -p docs_src --bin handling_errors` runs this page's app.

### The `?` operator

`?` after a `Result` returns its error from the function, and an `Option` can be turned into a `Result` first with `ok_or_else`:

```rust
{{#include ../../../docs_src/src/bin/handling_errors.rs:header}}
```

This reads like FastAPI's `raise`: the rest of the handler runs only when the item was found.

### Headers

`with_header` adds a header to the error response; `/items-header/bar` answers 404 with `x-error: There goes my error`.

### In the docs

Which `HttpError` a handler returns is decided as it runs, so the docs list only the 200 and the 422.
A 404 can be listed by hand with `responses(404 = "Item not found")` on the attribute, as [Response models and status codes](response-model.md#other-responses-in-the-docs) shows.

## Your own errors

Any error type can be returned from a handler by converting it into `thermite::Error`, which `?` and `.into()` do.
A type is an error when it implements `Debug`, here derived, `Display`, for its message, and the standard `Error` trait.
To cross into `thermite::Error` it must also be safe to send between threads (`Send + Sync`) and own its data (`'static`), which a struct of `String`s is:

```rust
{{#include ../../../docs_src/src/bin/handling_errors.rs:unicorn}}
```

`impl Error for UnicornError {}` has an empty body: the trait's methods all have defaults, so declaring it is enough.

On its own, an error that is not an `HttpError` answers 500 with `Internal Server Error` in plain text, as an unhandled exception does in FastAPI.
To answer it differently, register an exception handler for its type, the counterpart of `@app.exception_handler(UnicornException)`:

```rust
{{#include ../../../docs_src/src/bin/handling_errors.rs:app}}
```

The handler is a closure, `|_: &RequestInfo, error: &UnicornError| ...`, a function written inline, like a Python `lambda` that can hold several statements.
It gets the request and the error, as FastAPI's `(request, exc)`, and `_` names the request it doesn't read.
It borrows both (`&`), which Thermite still owns and lends to it, and returns anything a route handler can return.

`/unicorns/yolo` now answers 418 with:

```json
{"message":"Oops! yolo did something. There goes a rainbow..."}
```

## Errors with their statuses

An error type of your own can also say which status each of its cases answers, by deriving `IntoResponse`:

```rust
{{#include ../../../docs_src/src/bin/handling_errors_statuses.rs:imports}}

{{#include ../../../docs_src/src/bin/handling_errors_statuses.rs:error}}
```

`#[response(status = 404)]` on a variant answers it with that status, and the body is `{"detail": ...}` holding the error's `Display` text, as for an `HttpError`.
A status of 500 or more sends only its name, such as `{"detail":"Service Unavailable"}`, or `Internal Server Error` for a status without one: the message of a failure on the server's side, such as a database's, may hold what the client shouldn't see.
The response still carries the error, so an exception handler, or a log written from one, sees the whole message.
Every variant needs one, and the status is from 400 to 599, so a type that says nothing, or names a success, doesn't compile.
`description = "..."` describes the response in the docs, which otherwise use the status's name, such as `Not Found`.
A struct takes the attribute on the type instead.
A crate such as `thiserror` can derive `Display` and `Error` too, from an `#[error("...")]` on each variant.

```rust
{{#include ../../../docs_src/src/bin/handling_errors_statuses.rs:handler}}
```

`/items/bar` answers 409 with:

```json
{"detail":"bar is taken"}
```

Since the handler returns `Result<String, ItemError>`, the docs know every status it can answer, and list the 404 and the 409 with a `{"detail": string}` body, beside the 200 and the 422.
An exception handler for `ItemError` can still replace the answer, since the response carries the error, but not what the docs list.

The handler has to return `ItemError` itself.
`?` into a `thermite::Error` takes any error at all, so it can't know the error's statuses: an `ItemError` returned that way answers 500, and the docs list none of its statuses.

`cargo run -p docs_src --bin handling_errors_statuses` runs this example.

## The 422 body

A request that doesn't fit what the handler asks for never reaches the handler, and is answered with 422, such as this one from the [Path parameters](path-params.md) app for `/items/foo`:

```json
{"detail":[{"type":"int_parsing","loc":["path","item_id"],"msg":"Input should be a valid integer, unable to parse string as an integer","input":"foo"}]}
```

`detail` lists the problems with the request, up to 100 of them, each with:

- `type`: what kind of problem, using Pydantic's names (`missing`, `int_parsing`, `json_invalid`, ...)
- `loc`: where it is, starting with `path`, `query`, `header`, `cookie` or `body`, then the field names and list positions on the way to it; for a body that isn't valid JSON, the position where it breaks
- `msg`: a message for people, the same as Pydantic's
- `input`: the value that was sent; for a missing parameter `null`, and for a missing body field the object it is missing from. A field declared as a password, such as `OAuth2PasswordRequestForm`'s, is echoed as `"**********"`, and an input longer than 1 KiB of JSON is cut to fit
- `ctx`: for some types, more about the problem, worded by Thermite rather than by Pydantic

Since the shape is FastAPI's, a client written for a FastAPI service reads these errors as they are.
The number of errors and the size of each `input` are limits, so an invalid request can't make the answer larger than the request; [Defaults and limits](../advanced/defaults-and-limits.md#validation-errors) lists them and how to change them.
The docs list it under the `HTTPValidationError` schema, as FastAPI does.

### Changing it

An exception handler for `RequestValidationError` replaces the 422 for every route.
This app serves `read_item` from [Path parameters](path-params.md), with `item_id: i64`:

```rust
{{#include ../../../docs_src/src/bin/handling_errors_validation.rs:imports}}

{{#include ../../../docs_src/src/bin/handling_errors_validation.rs:app}}
```

`error.errors()` gives the entries of `detail`, each a `Value` read with `["loc"]` and `["msg"]`, and `/items/foo` now answers 400 with:

```text
["path","item_id"]: Input should be a valid integer, unable to parse string as an integer
```

The docs no longer list a 422, and since a status in `(StatusCode, body)` is chosen as the handler runs, they don't list the 400 either.

`cargo run -p docs_src --bin handling_errors_validation` runs this example.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/handling_errors.rs:test}}
```
