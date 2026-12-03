# A complete app

`examples/full-app` puts the guide's pieces together into one app of the kind you would deploy: settings from the environment, a database pool in [state](advanced/events.md), [routers](tutorial/bigger-applications.md), login with hashed passwords, and tests.
It is the small counterpart of FastAPI's [full-stack template](https://github.com/fastapi/full-stack-fastapi-template), without the frontend: users sign up, log in and keep a list of items that only they can see.

```console
SERVE_DOCS=true cargo run -p full-app
```

serves it on `http://127.0.0.1:8000`, with its docs at `/docs` and the database in `app.db` in the current directory.
The docs are there because `SERVE_DOCS` is `true`, which `app` reads to call `.docs(...)`, and because its `Cargo.toml` turns on Thermite's `docs-ui` feature; without the variable the app serves no docs, as a deployment keeping its API's shape to itself would want. Only `true` and `false` are read, and any other value stops the app starting, naming the variable.

## Layout

```text
examples/full-app/
├── Cargo.toml
├── schema.sql          the tables, created at startup
├── Dockerfile          see Docker
├── compose.yaml        the app behind Caddy, see HTTPS
├── Caddyfile
├── src/
│   ├── main.rs         reads the settings, waits for signals, serves
│   ├── lib.rs          app(settings), which main and the tests both call
│   ├── settings.rs     Settings from environment variables
│   ├── database.rs     the pool, as a resource
│   ├── error.rs        AppError, one error type for every handler
│   ├── password.rs     hashing off the worker threads
│   ├── auth.rs         login, logout and the current user
│   ├── users.rs        sign up, read yourself
│   ├── items.rs        create, list, read, update, delete
│   ├── utils.rs        a health check
│   └── message.rs
└── tests/
    ├── api.rs          the routes, through TestClient
    └── binary.rs       the built executable, started and stopped
```

The app is a library with a small `main`, so tests build the same app with `app(settings)` without starting a process.

| Route | What it does |
| --- | --- |
| `POST /users/signup` | Creates a user from an email, a password of at least 8 characters and a full name |
| `POST /login/access-token` | Takes a form with `username` (the email) and `password`, answers a bearer token |
| `POST /logout` | Ends the session of the token sent |
| `GET /users/me` | The user the token belongs to |
| `GET /items?skip=0&limit=100` | The user's items, a page at a time |
| `POST /items` | Creates an item |
| `GET`, `PUT`, `DELETE /items/{id}` | Reads, replaces or deletes one of the user's items |
| `GET /utils/health-check` | `true` while the database answers |

## The app

```rust
{{#include ../../examples/full-app/src/lib.rs:lib}}
```

The settings go into state, where the database and the login handler read them, and each module gives a `Router` with its prefix and tag.
The app answers only the hosts in `ALLOWED_HOSTS` and adds the security headers to its answers, as [In production](deployment/index.md#in-production) explains, and serves its docs pages only when `SERVE_DOCS` is `true`; `compose.yaml` sets it, for trying the app on your own machine.

## The database

The app uses [`sqlx`](https://crates.io/crates/sqlx) with SQLite, which keeps the database in a file and needs no server, so the app and its tests run anywhere.
In `Cargo.toml` it is built with `default-features = false` and three features: `runtime-tokio`, `sqlite-bundled`, which compiles SQLite into the app so no system library is needed, and `derive` for `FromRow`.

```rust
{{#include ../../examples/full-app/src/database.rs}}
```

The connections use SQLite's write-ahead log, so queries reading the database don't hold up one writing it, as the default journal would; it keeps two more files beside the database, `app.db-wal` and `app.db-shm`, which belong with it in a backup.

`Database` is a [resource](advanced/events.md): it connects when the app starts and closes the pool when it stops, and a database that cannot be opened stops the app from starting.
Handlers take it as `State<Database>` and pass `database.pool()` to their queries; the pool lends each query a connection and takes it back afterwards, so every worker thread shares it.

The tables are created by `schema.sql` with `CREATE TABLE IF NOT EXISTS`, which suits an example.
A real app that changes its tables over time keeps numbered migrations, as Alembic does for FastAPI; `sqlx` has them behind its `migrate` and `macros` features, and the `sqlx-cli` tool.

For PostgreSQL, the `postgres` feature takes the place of `sqlite-bundled`, `PgPool` the place of `SqlitePool`, and the queries use `$1` where SQLite uses `?`.

## Errors

Handlers fail in two ways: with an answer meant for the client, such as a 404, or because something underneath failed, such as the database.
One error type covers both, so `?` works on every call:

```rust
{{#include ../../examples/full-app/src/error.rs}}
```

`#[from]` makes `thiserror` write a `From` conversion for each variant, which is what `?` calls, as [Rust in a handler](learn/rust-in-a-handler.md) explains.
`IntoResponse` turns the error into the answer: an `HttpError` as it is, anything else logged with its cause and answered with a plain 500, so the client never sees a database's message.

## Who is asking

Login checks the password and stores a random token in the `sessions` table with its expiry.
A route that needs a user takes the `CurrentUser` dependency, which looks the token up:

```rust
{{#include ../../examples/full-app/src/auth.rs:current_user}}
```

`Needs` is a tuple, so the dependency takes the token and the database together.
An expired token matches no row, as does a token that was logged out, since logout deletes its row; both answer 401.
Passwords are stored hashed with Argon2, through the pure-Rust [`argon2`](https://crates.io/crates/argon2) crate, and checked on the blocking thread pool, as [Threads and workers](deployment/server-workers.md#blocking-work) shows.

FastAPI's template uses JWTs instead, tokens that carry the user and an expiry signed with a secret, so checking one needs no database.
The price is that a JWT stays valid until it expires, so logging out cannot end it; a session table can, at the cost of one query per request.
The token is stored as it is sent, so someone who can read the database can use a live session; storing a hash of it, such as SHA-256 from the `sha2` crate, closes that gap.

## A handler

```rust
{{#include ../../examples/full-app/src/items.rs:read_item}}
```

Every item query also matches `owner_id`, so a user reaches only their own items.
`fetch_optional` gives `None` when no row matches, which `ok_or_else` turns into the 404.

## Testing it

The tests build the app with an in-memory database, so each test starts from an empty one.
They use `TestClient`, which its `Cargo.toml` turns on for the tests only, with the `test-client` feature under `[dev-dependencies]`:

```rust
{{#include ../../examples/full-app/tests/api.rs:helpers}}
```

```rust
{{#include ../../examples/full-app/tests/api.rs:test}}
```

For `sqlite::memory:`, sqlx makes one in-memory database for the pool, which its connections share, and a new one for each pool, so the tests do not see each other's users.
The database is gone once its last connection closes, which is why the pool never closes connections for being idle or old.
`ALLOWED_HOSTS` is `testserver`, the host `TestClient` sends, and the tests of the hosts themselves set a `Host` header of their own.
`tests/binary.rs` runs the built executable with its settings in the environment, sends it a request and, on Linux and macOS, stops it with `SIGTERM`.

`cargo test -p full-app` runs both.

## What it leaves out

Next to FastAPI's template, the app has no frontend, no email for password recovery, no superuser or user administration, and no migrations.
The pages on [deployment](deployment/index.md) build it into a [Docker](deployment/docker.md) image and put it behind a gateway with [HTTPS](deployment/https.md).
