# Deployment

A Thermite app compiles to one executable with the server inside it, so deploying it means building that file and running it somewhere.

The pages in this part follow the [complete app](../full-app.md) in `examples/full-app`, which is built and tested with the rest of the workspace:

- [Threads and workers](server-workers.md): how one process uses every core
- [Docker](docker.md): a small image built in two stages
- [HTTPS](https.md): a gateway in front that holds the certificate, reaching the app through a port or, [on the same machine](https.md#a-gateway-on-the-same-machine), a Unix socket

## A release build

`cargo run` and `cargo build` compile a debug build: quick to compile, slow to run, with checks such as integer overflow turned on.
A deployed app is compiled with optimizations:

```console
cargo build --release
```

The executable lands in `target/release/`, named after the package, with `.exe` on Windows.
It needs no Rust toolchain to run and links only against the system's C library, so it can be copied to any machine with the same operating system and CPU architecture.
A machine with a different one, such as a Linux server when you develop on Windows or macOS, needs the app compiled for it; [Docker](docker.md) does that for you by building inside Linux.

Some crates are so slow without optimizations that tests become painful, such as the password hashing in the complete app.
A profile override in the workspace's `Cargo.toml` optimizes just those crates in debug builds:

```toml
[profile.dev.package.argon2]
opt-level = 3
```

## Settings from the environment

A deployed app reads its settings, such as the database's address or the address to listen on, from environment variables.
Thermite has no settings helper, and a function reading `std::env::var` is enough:

```rust
{{#include ../../../examples/full-app/src/settings.rs:settings}}
```

Each setting has a default suited to running on your own machine, and a deployment overrides it, as the [Dockerfile](docker.md) does with `ADDRESS` and `DATABASE_URL`, and the [Compose file](https.md#the-app-behind-caddy) with `ALLOWED_HOSTS`.
`from_lookup` takes the lookup as a function, so tests pass their own variables without changing the process's environment, which every test in the process shares.
A value that does not parse stops the app before it starts, naming the variable:

```console
Error: SettingsError { name: "DATABASE_MAX_CONNECTIONS", value: "none", expected: "a number above 0" }
```

Secrets such as a database password are set the same way, through the environment or the secret store of your platform, and never written into the image.

## In production

Thermite starts closed where it can: cookies are `Secure` and `HttpOnly`, no CORS origin is allowed, no proxy is trusted, and requests and connections have limits.
What it cannot know is where the app is served, so a deployed app adds that itself:

- **HTTPS**, from the gateway in front, which also redirects plain requests and sends `Strict-Transport-Security`, as [HTTPS](https.md#redirects-and-hsts) shows. Tokens and passwords go with every request, so nothing is served over plain HTTP.
- **`TrustedHostMiddleware`** with the hosts the app is reached by, so a request naming another host is answered 400. Without it, the URLs the app builds from the `Host` header, `url_for`'s and `base_url()`, name whatever host the request sent, and a page on another site can reach an app on a private network through a name of its own that it points at the app's address, which is DNS rebinding.
- **`SecurityHeadersMiddleware`**, added last so it runs first and its headers are on every answer the app and the other middleware give, their 400s included. The server's own answers, such as a 413 for a body past its limit or a 503 for a timeout, go out without them.
- **A rate limit**, with the `rate-limit` feature, at least on the routes worth guessing at, such as logging in, as [Rate limiting](../advanced/rate-limiting.md) shows, unless the gateway limits requests. Behind a gateway it needs the gateway among the trusted proxies, or every client counts as the gateway.
- **Trusted proxies**: only the gateway, and only when the app needs the client's address or scheme, as [Behind a proxy](../advanced/behind-a-proxy.md#the-clients-address-and-scheme) explains.
- **The docs pages**: an app serves its document and docs pages only when `.docs(...)` names them, as [Docs URLs](../tutorial/metadata.md#docs-urls) shows, so an API whose shape is nobody else's business leaves them off; the complete app serves them only when `SERVE_DOCS` is `true`. Served, the pages load Swagger UI and ReDoc from the app itself, with a `Content-Security-Policy` that allows nothing else, so they need no CDN.

[Advanced middleware](../advanced/middleware.md#the-middleware-thermite-provides) describes each middleware, and [Defaults and limits](../advanced/defaults-and-limits.md) lists the limits to check against what the app expects.

The complete app reads its hosts from `ALLOWED_HOSTS`, a list separated by commas such as `example.com,*.example.com`, which defaults to `localhost,127.0.0.1` for running it on your own machine, and serves its docs when `SERVE_DOCS` is `true`; any value other than `true` or `false` stops it starting, naming the variable:

```rust
{{#include ../../../examples/full-app/src/lib.rs:app}}
```

`Settings` builds the `TrustedHostMiddleware` while reading the environment, so a list it cannot use stops the app before it starts, naming the variable, as any other setting does.
A host name followed by a space, as in `example.com, api.example.com`, is one of those: the value is taken as it is written.
The app is given a copy of the middleware with `.clone()`, as `settings` itself moves into the app's state on the next lines.

## Logs

The server logs each request through [`tracing`](https://crates.io/crates/tracing), as [Server settings](../advanced/server-settings.md#the-access-log) explains, and stays silent until the program installs a subscriber.
The complete app installs one from [`tracing-subscriber`](https://crates.io/crates/tracing-subscriber) that writes to standard output, where Docker and most platforms collect logs:

```text
2026-11-16T20:03:25.054976Z  INFO thermite::access: request client=172.21.0.3:46560 method=POST path=/users/signup version=HTTP/1.1 status=200 duration_ms=30.92 complete=true
```

It is built with `default-features = false` and the `fmt` and `std` features, so it writes no colour codes, which would clutter collected logs.

## Stopping

Platforms stop an app with `SIGTERM`, and kill it if it is still running after a grace period, 10 seconds for `docker stop`.
The complete app waits for `SIGTERM` as well as Ctrl+C, so a stop finishes the requests in progress, as [Stopping gracefully](../advanced/server-settings.md#stopping-gracefully) describes:

```rust
{{#include ../../../examples/full-app/src/main.rs:shutdown}}
```

A program that has not asked for a signal gets the system's default for it, which for `SIGTERM` ends the process at once.
`tokio::signal::ctrl_c()` asks only once it is first awaited, and the server awaits its shutdown future only once the app has started, so a signal that comes during startup would kill the app.
`listen_for_shutdown` asks for the signals in `main`, before the server binds, and a task passes each one on through a [`Notify`](https://docs.rs/tokio/latest/tokio/sync/struct.Notify.html), which the function given to `serve_with_shutdown` waits on.
`notify_one` keeps a signal that comes before anyone waits, and the server calls the function again for the second signal, which skips the rest of the shutdown.

`#[cfg(unix)]` compiles an item only on Unix systems such as Linux and macOS, where `tokio::signal::unix` exists, and `#[cfg(windows)]` only on Windows, which has Ctrl+C but no `SIGTERM`.
Asking for a signal can fail, and then the app does not start, rather than running with no way to stop it gracefully.
A test runs the built executable, sends it `SIGTERM` as soon as it serves, and checks that it exits successfully.
