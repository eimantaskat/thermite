# Response models and status codes

## The return type is the response model

FastAPI takes a `response_model`, or reads the return annotation, to filter and document what a handler sends.
In Thermite the return type does both: `Json<UserOut>` sends a `UserOut` and nothing else, and the docs show its schema.

A model for what comes in and another for what goes out keep a password from ever being sent back:

```rust
{{#include ../../../docs_src/src/bin/response_model.rs:imports}}

{{#include ../../../docs_src/src/bin/response_model.rs:users}}
```

`UserOut` has no `password` field, so no handler returning it can leak one.
It is only ever sent, so there are no unknown fields to refuse: it takes `#[model(unknown_fields = "ignore")]`, which also keeps `"additionalProperties": false` out of its schema in the docs, as in FastAPI's.
The handler reads the password to check its length, answering 400 with an [`HttpError`](handling-errors.md) when it is too short, and then moves the other fields into a `UserOut`.

`user.username` moves the `String` out of `user` rather than copying it.
In Rust every value has one owner, here the handler's `user`; moving a field hands it to the new struct, and the compiler then refuses any later use of `user.username`, so no copy is needed and none is made.

Sending `{"username": "ada", "password": "correct horse", "email": "ada@example.com"}` answers:

```json
{"username":"ada","email":"ada@example.com","full_name":null}
```

The docs show `UserOut` as the 200 response:

```json
"200": {
  "description": "Successful Response",
  "content": {
    "application/json": {
      "schema": {"$ref": "#/components/schemas/UserOut"}
    }
  }
}
```

`cargo run -p docs_src --bin response_model` runs this page's app.

## What a handler can return

| Return type | Response | In the docs |
| --- | --- | --- |
| `Json<T>` | `T` as JSON, `Content-Type: application/json` | a 200 with `T`'s schema |
| `&'static str`, `String` | the text, `Content-Type: text/plain; charset=utf-8` | a 200 with `text/plain` |
| `()` | an empty 200 | a 200 without a body |
| `StatusCode` | that status with an empty body | nothing |
| `(StatusCode, body)` | the body with that status, unless the body is itself an error, such as a `Json` that failed to serialize | the body's errors only |
| `Result<T, E>` | `T` when it is `Ok`, `E` when it is `Err` (see [Handling errors](handling-errors.md)) | `T`, and `E`'s errors |

A `Json<Option<T>>` sends `null` for `None`, and the docs show it as `anyOf` `T`'s schema and `null`.
A map such as `Json<HashMap<String, u8>>` is shown with its values' schema under `additionalProperties`, and an integer narrower than `i64` with its type's `minimum` and `maximum`, as it is in a request.

A returned `String` is sent as plain text, where FastAPI's `return "x"` sends the JSON string `"x"`; `Json(text)` sends JSON.

`&'static str` is text written into the program, which lives as long as it runs (`'static`), so the handler can return it without copying it.

## Status codes

FastAPI's `status_code=201` is `status = 201` on the route attribute:

```rust
{{#include ../../../docs_src/src/bin/response_model.rs:status}}
```

The `Item` the handler returns is sent with a 201.
The status can also be one of `StatusCode`'s named constants, `status = StatusCode::CREATED`, as FastAPI's `status.HTTP_201_CREATED`; a number that is not a status, such as `status = 42`, does not compile.
As in FastAPI, the route's status applies to the data a handler returns, a `Json`, text or `()`; an error keeps its own status, and so does a status the handler picks as it runs, with `(StatusCode, body)` or a `Response`.
A stream also keeps its 200, as in FastAPI, though the docs list it at the route's status.
A status sent without a body, such as `status = 204`, is sent without one, and a route with it whose handler returns a `Json` or text is refused when it is added, as FastAPI refuses a response model on a 204.
An `Err` keeps its own status, so text or JSON returned as an error isn't listed at the route's status; the docs list only the error statuses `E` describes, such as the 401 of a security scheme's `NotAuthenticated`.

The docs list the 201 in place of the 200, beside the 413, 415 and 422 any route with a body can answer:

```json
"201": {
  "description": "Successful Response",
  "content": {
    "application/json": {
      "schema": {"$ref": "#/components/schemas/Item"}
    }
  }
}
```

## Other responses in the docs

A handler can answer statuses its types don't show, such as a 404 from a `Response` it builds; FastAPI's `responses=` lists them, and so does `responses(...)` on the attribute:

```rust
{{#include ../../../docs_src/src/bin/response_model.rs:responses}}
```

Each entry is a status, a number or a `StatusCode`, and a description, with the body's type beside it in parentheses when the response has one.
A route added without an attribute, with `.post(path, handler)`, gets the same from the `Handler` trait: `handler.status(StatusCode::CREATED)`, `.response(status, description)` and `.response_with_body::<T>(status, description)`.
A trait's methods can only be called where the trait is imported, so these need `Handler` in the `use` line.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/response_model.rs:test}}
```
