# Testing dependencies with overrides

A test may want a dependency to give something other than what it gives in production: a fixed user rather than one looked up from a token, or a database of its own.
FastAPI replaces it through `app.dependency_overrides`:

```python
app.dependency_overrides[get_current_user] = override_get_current_user
```

Thermite does this with `App::dependency_override`.

## The app

`CurrentUser` looks the `x-token` header up in a database of users, which the app gets as state:

```rust
{{#include ../../../docs_src/src/bin/testing_dependencies.rs:imports}}

{{#include ../../../docs_src/src/bin/testing_dependencies.rs:app}}
```

`cargo run -p docs_src --bin testing_dependencies` runs this page's app, with a user `alice` whose token is `coneofsilence`.

## Overriding it in a test

```rust
{{#include ../../../docs_src/src/bin/testing_dependencies.rs:test}}
```

`dependency_override` takes a closure that makes the dependency's value: `|| async { ... }` is a closure taking nothing that returns a future, the way a Python `lambda` would return a coroutine.
It runs once per request, in place of the dependency's `resolve`, so each request gets a fresh value; for a dependency that [resolves for each use](../tutorial/dependencies.md#a-dependency-resolved-for-each-use), it runs again for each use.
The type it overrides comes from what the closure returns, `CurrentUser` here.
`Err::<CurrentUser, _>` names it when the closure only ever fails, as in the second test.

It returns a `Result` with the dependency's `Rejection`, so a test can check what the app answers when the dependency refuses, as a FastAPI override can raise an `HTTPException`.

The closure takes no arguments, so unlike a FastAPI override it can't read the request or need other dependencies; it makes the value from what it captures.
A test that shares something with the override, here who is signed in, keeps it in an `Arc`.
The future the closure returns must own what it uses, since it runs after the call that made it, so the closure clones the `Arc` for each future before the `async move`:

```rust
{{#include ../../../docs_src/src/bin/testing_dependencies.rs:shared}}
```

The override is fixed once the app starts, but what it shares isn't, so the test changes who is signed in between requests.

The override counts wherever `CurrentUser` is taken: by a handler, or by another dependency that needs it, on every route of the app.
The app is a builder, so the override is set before the `TestClient` starts it, and a test that wants other overrides builds another app.

## What the override skips

The override runs instead of `resolve`, so what the dependency needs isn't extracted: the tests above never add the `Users` state, and the app still starts.
Credentials a [security scheme](../tutorial/security.md) reads are skipped too, as in FastAPI, so a request without them is no longer refused with a 401.
State taken outside the overridden dependency, by the handler or another dependency, is still checked when the app starts.

When the dependency has a [`close`](../tutorial/dependencies-with-yield.md), it still runs, on the value the override made, so a fake transaction still commits or rolls back.

## What it doesn't change

The route's docs stay those of the dependency it overrides, as in FastAPI.
So do the parameters that are validated, since they are checked from the route's description before any dependency runs.
A request without the `x-token` header is still refused, though the override doesn't read it:

```json
{"detail":[{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null}]}
```

FastAPI validates the override's parameters instead, so there it would pass.
A test sends what the route documents, as a client of the real app would.
