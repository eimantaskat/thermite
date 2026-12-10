# Testing

[`TestClient`](../api/thermite/struct.TestClient.html) sends requests to an app without opening a port, as FastAPI's `TestClient` does.
Every page of this tutorial ends with a test written this way.

It needs Thermite's `test-client` feature, as FastAPI's needs httpx installed.
Turned on under `[dev-dependencies]`, it is built for `cargo test` and left out of the app, so this line goes beside the `thermite` line of `[dependencies]`, from the same source; [Cargo features](../advanced/features.md) lists the rest:

```toml
[dev-dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["test-client"] }
```

This page's app reads an item and creates one, both behind a token header:

```rust
{{#include ../../../docs_src/src/bin/testing.rs:imports}}

{{#include ../../../docs_src/src/bin/testing.rs:app}}
```

`check_token(&header)?` returns the `HttpError` from the handler when the token is wrong, and goes on otherwise.

`cargo run -p docs_src --bin testing` runs this page's app, and `main` is the same as in [First steps](first-steps.md).

## The tests

```rust
{{#include ../../../docs_src/src/bin/testing.rs:test}}
```

`cargo test` runs them, and `cargo test refuses` runs only the tests whose names contain `refuses`.

## Step by step

### Where the tests live

`#[cfg(test)]` compiles the module only for `cargo test`, so the tests aren't part of the program you ship.
`use super::*` brings in everything from the file around the module, private items included, so the tests can call `app()`.

Tests that use only the crate's public items go in a `tests/` directory instead, one file per group, like FastAPI's `test_main.py`.
Those can't reach the items of a binary, so the app is then built in `src/lib.rs`, with a `pub fn app()`, and `src/main.rs` only serves it.

### Starting the client

`#[tokio::test]` runs the test on a tokio runtime, as `#[tokio::main]` runs `main`.
`TestClient::start` starts the app, running its startup as the server would, and fails if the startup does, such as when a route needs state the app was never given.
`client.stop()` stops it again, like leaving FastAPI's `with TestClient(app) as client:` block.
It holds the app to the server's request timeout, 60 seconds, and background task timeout, 5 minutes, which `with_request_timeout` and `with_background_task_timeout` change, refusing a zero timeout as the server does.

Each test returns a `Result`, so `?` can be used on anything that may fail, and an `Err` fails the test with its message.

### Requests

`client.get(path)` and `client.post(path)`, and the other methods, start a request.
It can be given:

- `.header(name, value)` for a header;
- `.json(&value)` for a JSON body made from any `Serialize` value, here the same `Item` the app reads;
- `.form(pairs)` for a form, and `.multipart(&form)` for files, as on [Request files](request-files.md);
- `.body(bytes)` for a body sent as it is.

`.send().await?` sends it and waits for the whole response.
A path or query written with characters past ASCII, such as `client.get("/items/café")`, is sent percent-encoded, `/items/caf%C3%A9`, as an HTTP client sends it, since the app refuses a request target holding a raw byte that isn't ASCII.

### Responses

A `TestResponse` has `status()`, `headers()`, and the body as `text()?`, `body()` for the bytes, or `json()?`.
`json()` reads the body into any type that implements `Deserialize`: a `Value` to look into freely, as in `refuses_a_bad_token`, or a model such as `Item`, as in `creates_an_item`.

Comparing the whole `text()` against the expected JSON, as most of these pages do, also checks the order of the fields.

## Testing against other state

What a test needs to change, such as the database, can be given to the app as state, and a test builds the app with its own: `app()` can take the state as an argument.
A dependency can also be swapped for one the test makes, as FastAPI's `app.dependency_overrides` does: [Testing dependencies with overrides](../advanced/testing-dependencies.md).

## Cookies and redirects

The client keeps the cookies the app sets and follows its redirects, as FastAPI's does, so a test can log in and go on as a browser would.
This app logs a user in with a form, setting a cookie and sending them on to `/me`:

```rust
{{#include ../../../docs_src/src/bin/testing_sessions.rs:app}}
```

```rust
{{#include ../../../docs_src/src/bin/testing_sessions.rs:test}}
```

`post("/login")` gets the `303` and then sends a `GET` to `/me` itself, with the cookie the `303` set, so the answer is `Hello alice`.
As in httpx, a `303`, a `302`, or a `301` to a `POST`, goes on as a `GET` without the body, and a `307` or `308` repeats the request as it was.
After more than 20 redirects in a row, `send` fails with `TestRequestError::TooManyRedirects`, so an app redirecting in a loop fails its test rather than hanging it; `.with_max_redirects(5)?` on the client lowers or raises the count, up to 100.

The jar sends a cookie back as a browser does: to the host that set it, under its `Path`, and over `https` only when it is `Secure`.
A cookie set with `Max-Age=0` or an `Expires` in the past, as `delete_cookie` sets one, is forgotten.
`client.cookie("session")` reads one, `client.set_cookie(TestCookie::new("session", "alice"))?` gives every later request one, like httpx's `client.cookies.set`, and `client.clear_cookies()` forgets them all.
A request given its own `Cookie` header sends only that one.

### Where a response came from

```rust
{{#include ../../../docs_src/src/bin/testing_sessions.rs:history}}
```

`url()` is the URL of the request a response answers: after redirects, the last one sent.
`history()` lists the redirects followed on the way, the first one first, each read whole with its own status, headers and `url()`; their own `history()` is empty, the redirects before one being the ones before it in the list.

A cookie the test sets goes to every host and path unless its `TestCookie` says otherwise: `.path("/me")` sends it to `/me` and the paths below it, and `.domain("example.com")` to that host and those under it, as the `Path` and `Domain` attributes of a `Set-Cookie` do.
It replaces a cookie with the same name, domain and path, whichever set it.
`set_cookie` refuses, with an `InvalidTestCookie`, a cookie the app would not read back as set: a name that isn't a token, a value with a `;`, which would start a second cookie, a character outside printable ASCII or a space at either end, a domain that isn't a host name or IPv4 address, such as one with a port, a leading or trailing dot or an empty label, or a path that doesn't start with `/`.
It takes every value `SetCookie` writes, quoted ones included; a test that checks how the app answers a malformed cookie sends its own `Cookie` header instead.

### Run

`client.run(async |client| { ... })` is the counterpart of `with TestClient(app) as client:`.
It runs the closure with the client and stops the app afterwards, even when an `assert_eq!` inside fails, and gives back what the closure returns.
A failed assertion panics, so without `run` the test would end before reaching `client.stop()`, and the app's resources would not be stopped.

An `async |client| { ... }` is an async closure: a closure, like Python's `lambda`, whose body can `.await`.
`-> Result<(), Box<dyn Error>>` names what it returns, so that `?` inside knows which error to turn the failures into; the test returns the same `Result`.
The closure borrows `client` and can't keep it past its end, which is how `run` knows that once the closure has finished, nothing still uses the client it stops.

## The base URL and redirects left as they are

```rust
{{#include ../../../docs_src/src/bin/testing_sessions.rs:settings}}
```

`with_base_url` is FastAPI's `TestClient(app, base_url=...)`.
Requests go to `https://testserver` unless it says otherwise, so `RequestInfo::scheme` reads `https` and a cookie, `Secure` unless told otherwise, goes back along.
`https://example.com` sends `Host: example.com`; an `http://` URL makes the requests plain, as when testing `HttpsRedirectMiddleware`, and then, as in a browser, a `Secure` cookie a response sets is ignored and one already held isn't sent.
Nor can a plain response replace or delete a `Secure` cookie the jar holds under the same name, for that host or one sharing its domain, at a path the new cookie's path lies under.
A cookie named with `__Secure-` or `__Host-` that breaks its prefix's rules is ignored too.
A path in the base URL, as in `https://example.com/api`, goes before every request's.
A request may name an absolute URL of its own, such as `client.get("https://other.test/items")`.

`.follow_redirects(false)` answers with the redirect itself, so a test can check where it points.
The cookie the redirect set is in the jar all the same.
Given to the client, as `TestClient::start(app()?).await?.follow_redirects(false)` in the test above, it holds for every request, and a request's own `.follow_redirects(true)` still follows.
