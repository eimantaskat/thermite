# Dependencies with yield

A FastAPI dependency can `yield` its value and run code after the handler, such as committing a database transaction or closing a session:

```python
async def get_db():
    db = DBSession()
    try:
        yield db
    finally:
        db.close()
```

In Thermite that code goes in the dependency's `close`, beside `resolve`.
Rust has no generators that a framework can resume, so the two halves are two functions of the same trait.

## A transaction per request

The app keeps its items in a stand-in for a database, shared through the app's state:

```rust
{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:imports}}

{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:database}}
```

Each request gets its own `Transaction`, which collects what the handler inserts and commits it in `close`:

```rust
{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:transaction}}
```

`close` takes `self`, the value `resolve` made.
The handler got a clone of it, and since both share the same `pending` list through an `Arc`, `close` sees what the handler inserted.
Taking `self` by value, rather than `&self`, means `close` owns the transaction and can use it up, as committing does.

`outcome` says how the request went, the `except` branch of the Python version:

- `Outcome::Succeeded` when the handler answered without an error;
- `Outcome::Failed` when the handler answered an error such as an `HttpError`, panicked, or an extractor after the dependency rejected, and when a dependency that closed before this one failed.

So `Transaction` commits after a success and drops its pending items, a rollback, after a failure.

```rust
{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:routes}}

{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:app}}
```

`cargo run -p docs_src --bin dependencies_with_yield` runs this page's app.

`POST /items` with `{"names": ["bolt", "nut"]}` answers `created`, and `GET /items` then answers `["bolt","nut"]`.
`{"names": ["washer", ""]}` answers 400 after `washer` was inserted, and `washer` is never committed:

```json
{"detail":"a name can't be empty"}
```

A handler that returns `(StatusCode::NOT_FOUND, body)` has answered data, not an error, so its dependencies still close with `Succeeded`, as a FastAPI handler that returns a `JSONResponse` with a 404 doesn't raise into them.

## When it runs

`const CLOSES` says whether `close` runs at all, and when after a success:

| | `Closes::AfterResponse` | `Closes::BeforeResponse` |
| --- | --- | --- |
| After a success | once the response and its background tasks are sent | before the response is sent |
| After a failure | before the error response is sent | before the error response is sent |
| FastAPI | `Depends(scope="request")`, its default | `Depends(scope="function")` |

A constant in a trait is a value each implementation may set, like a class attribute that a subclass overrides.
Its default, `Closes::Never`, is for the dependencies without a `close`, FastAPI's dependencies that return rather than yield: their value is dropped as soon as the handler's copies are, and they cost nothing after the handler.
Rust can't tell whether an implementation wrote its own `close`, so a dependency that writes one sets `CLOSES` too; without it, its `close` never runs.

`AfterResponse` suits a value the response still uses after the handler returns, such as a session a streamed body reads from: it closes once the last chunk is sent.
`Transaction` sets `BeforeResponse`, so its commit runs before the response, and a commit that fails answers in place of the handler's response.
Posting `bolt` again conflicts with the item already there:

```json
{"detail":"bolt already exists"}
```

`close` returns a `Result`, and its `Err` is the dependency's `Rejection`, as for `resolve`, so the docs already list it.
A failure to close after the response is sent can't change the response, so it's logged through `tracing` instead.
Either way, the dependencies closing after it get `Outcome::Failed`.

## Several of them

Dependencies close in the reverse order they were resolved, so one closes before what it needs, as Python's nested `with` blocks or FastAPI's yields unwind.
Those with `Closes::BeforeResponse` close first.
A dependency that closes after the response can't need one that closes before it, since it would go on using it after it closed; as in FastAPI, the app then refuses to start, with a `StartupError::DependencyScope` naming both.
Each dependency closes once per request, however many arguments and other dependencies took it, as it resolves once; one that [resolves for each use](dependencies.md#a-dependency-resolved-for-each-use) closes each value it made, the last resolved first.

A WebSocket's dependencies close once its handler returns, with `Failed` when it returns a `WebSocketDisconnect`, as FastAPI raises the disconnect into them.

When a request ends before its dependencies get to close, they still close, with `Failed`, on a task of their own: when the client goes away while the handler runs, when a streamed body fails, or when a background task or another `close` panics.
Rust drops a future it no longer polls without running more of it, so the closes run on a new task instead of after the handler.

## Compared with FastAPI

- The query, path, header, cookie and body parameters are validated before any extractor runs, so a 422 closes nothing, as nothing was resolved. FastAPI sets up the dependencies before it validates, then raises the validation error into them.
- A `close` can't swallow the handler's error to turn it into a success: the error response stays. FastAPI answers 500 when a dependency catches the exception without raising it again.
- When a request ends early, such as when the client goes away or a background task panics, the dependencies left close on a task of their own, so they may run alongside what comes next, where FastAPI unwinds them in place.
- A dependency with a `close` says so with `const CLOSES`, which FastAPI tells from the `yield` itself.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/dependencies_with_yield.rs:test}}
```
