# Docker

A Docker image holds the app together with everything it needs to run, so the same image runs on your machine, in CI and in production.
FastAPI's image copies the Python source and installs its packages; a Thermite image only needs the compiled executable, so it is built in two stages: one with Rust to compile the app, and a small one that receives only the executable.

## The Dockerfile

The [complete app](../full-app.md)'s `Dockerfile`:

```dockerfile
{{#include ../../../examples/full-app/Dockerfile}}
```

- The build stage uses the official `rust` image of the Rust version the workspace pins, on Debian 13, so the executable is compiled for Linux whatever system you build on.
- The cache mounts keep the downloaded crates and compiled dependencies between builds, so a change to the app recompiles only the app. `cargo build --locked` fails instead of changing `Cargo.lock`, so the image gets exactly the versions you tested.
- `target/` is a cache mount, so it is gone once the step ends, which is why the executable is copied out within the same `RUN`.
- The final stage is Google's [distroless](https://github.com/GoogleContainerTools/distroless) `cc` image: the C library, certificates and time zones, with no shell or package manager. The complete app's image takes about 53 MB on disk and 14 MB compressed in a registry. `debian:trixie-slim` also works, and adds a shell for debugging.
- The `nonroot` variant runs the app as an unprivileged user, so `/data`, where the database lives, is created in the build stage and handed to that user.
- `ADDRESS=0.0.0.0:8000` listens on every interface, since a connection from outside the container never comes from `127.0.0.1`.

The app depends on the thermite crates by path, so the image is built from the workspace root, where the build can see them:

```console
docker build -f examples/full-app/Dockerfile -t full-app .
docker run -p 8000:8000 -v full-app-data:/data full-app
```

`-v full-app-data:/data` keeps the database in a named volume, so it survives a new container.
The app answers only `localhost` and `127.0.0.1` unless `ALLOWED_HOSTS` says otherwise, so opening it by another name or address, such as the server's IP, needs `-e ALLOWED_HOSTS=...` with that name.
A `.dockerignore` at the root leaves `target/` and `.git` out of what Docker sends to the build.
It also leaves out `rust-toolchain.toml`, so the build uses the image's toolchain instead of downloading the pinned one.

An app in its own repository, depending on thermite from git as the [installation](../index.md#installation) shows, needs neither: its `Dockerfile` copies its own directory and builds with `cargo build --release --locked`.

## Stopping the container

`docker stop` sends `SIGTERM`, waits 10 seconds and then kills the container.
The app stops gracefully on `SIGTERM`, as [Deployment](index.md#stopping) shows, so a stop finishes the requests in progress and closes the database.
The server's own shutdown timeout is 30 seconds, longer than that grace period, so the app's `main` sets it to 8 with `with_shutdown_timeout`, and the database is closed before the kill comes.
The executable is the container's `ENTRYPOINT` in its exec form, a list rather than a string, so it runs as the container's first process and receives the signal, where a string would run it under a shell that does not pass the signal on.
