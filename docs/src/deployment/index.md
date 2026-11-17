# Deployment

A FastAPI app is deployed as Python source together with its interpreter, its packages and uvicorn.
A Thermite app compiles to one executable with the server inside it, so deploying it means building that file and running it somewhere.

The pages in this part follow the [complete app](../full-app.md) in `examples/full-app`, which is built and tested with the rest of the workspace:

- [Threads and workers](server-workers.md): how one process uses every core, in place of uvicorn's `--workers`
- [Docker](docker.md): a small image built in two stages
- [HTTPS](https.md): a gateway in front that holds the certificate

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
FastAPI apps usually do this with pydantic-settings.
Thermite has no settings helper, and a function reading `std::env::var` is enough:

```rust
{{#include ../../../examples/full-app/src/settings.rs:settings}}
```

Each setting has a default suited to running on your own machine, and a deployment overrides it, as the [Dockerfile](docker.md) does with `ADDRESS` and `DATABASE_URL`.
`from_lookup` takes the lookup as a function, so tests pass their own variables without changing the process's environment, which every test in the process shares.
A value that does not parse stops the app before it starts, naming the variable:

```console
Error: SettingsError { name: "DATABASE_MAX_CONNECTIONS", value: "none", expected: "a number above 0" }
```

Secrets such as a database password are set the same way, through the environment or the secret store of your platform, and never written into the image.

## Logs

The server logs each request through [`tracing`](https://crates.io/crates/tracing), as [Server settings](../advanced/server-settings.md#the-access-log) explains, and stays silent until the program installs a subscriber.
The complete app installs one from [`tracing-subscriber`](https://crates.io/crates/tracing-subscriber) that writes to standard output, where Docker and most platforms collect logs:

```text
2026-11-16T20:03:25.054976Z  INFO thermite::access: request client=172.21.0.3:46560 method=POST path=/users/signup version=HTTP/1.1 status=200 duration_ms=30.920441999999998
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
