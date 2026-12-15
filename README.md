# thermite

[![CI](https://github.com/eimantaskat/thermite/actions/workflows/ci.yml/badge.svg)](https://github.com/eimantaskat/thermite/actions/workflows/ci.yml)

A web framework for typed, self-documenting APIs in Rust, inspired by FastAPI.

An experimental project in an early state: not ready for real use, and the API will change.

## Example

```rust
use serde::{Deserialize, Serialize};
use thermite::{App, DocsPaths, Json, Model, RouteError, Server, get, post, routes};

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    #[model(min_length = 1, max_length = 50)]
    name: String,
    #[model(gt = 0.0)]
    price: f64,
}

#[get("/")]
async fn root() -> &'static str {
    "Hello World"
}

#[post("/items")]
async fn create_item(Json(item): Json<Item>) -> Json<Item> {
    Json(item)
}

fn app() -> Result<App, RouteError> {
    App::new()
        .docs(DocsPaths::new().swagger_ui("/docs"))
        .routes(routes![root, create_item])
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}
```

## Highlights

- Extractors for path, query, headers, cookies, JSON, forms and files, validated against their models, with one 422 body for every validation failure
- An OpenAPI document generated from the same types, and Swagger UI and ReDoc built in, served only where the app names them
- Dependencies injected into handlers, with cleanup, overridable in tests; security with API keys, HTTP Basic, bearer tokens and OAuth2 scopes
- Middleware (CORS, GZip, rate limiting), background tasks, static files, streaming, server-sent events and WebSockets
- `TestClient`, which sends requests to an app without opening a port
- Closed by default: every resource a request can use is bounded, by a named setting or a fixed value, and security settings start safe ([Defaults and limits](https://eimantaskat.github.io/thermite/advanced/defaults-and-limits.html))

## Install

Thermite is not on crates.io yet. Until the first release, add it from GitHub:

```toml
[dependencies]
serde = { version = "1", features = ["derive"] }
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["docs-ui"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Optional parts are [Cargo features](https://eimantaskat.github.io/thermite/advanced/features.html), all off by default but `server`: the example needs `docs-ui`, and `TestClient` needs `test-client`. A crate of models shared with a client turns the default features off and builds no server.

## Documentation

- [User guide](https://eimantaskat.github.io/thermite/): from first steps to deployment
- [API reference](https://eimantaskat.github.io/thermite/api/thermite/): every public type, trait and macro

## Layout

| Path | Purpose |
| --- | --- |
| `crates/thermite-core` | The runtime: server, routing, validation, errors and OpenAPI, all driven by route descriptions as plain data |
| `crates/thermite` | Rust front-end that turns Rust handlers into route descriptions |
| `crates/thermite-macros` | The derive and route attribute macros, re-exported by `thermite` |
| `examples/full-app` | A complete app: settings, a database, login, tests and a Dockerfile |
| `examples/shared-models` | Models for a server and its clients, built without the server |
| `docs`, `docs_src` | The user guide (mdBook), and the tested program behind each page and behind the example above |
| `benchmarks` | Comparisons with other frameworks, run by hand |
| `fuzz` | cargo-fuzz targets for the request parsers |

## Development

The toolchain is pinned in `rust-toolchain.toml`. [CI](.github/workflows/ci.yml) runs formatting, clippy and coverage, and the tests for each feature on Linux and Windows; the core of it locally:

```sh
cargo fmt --all --check
cargo hack clippy --workspace --each-feature --all-targets -- -D warnings   # needs cargo-hack
cargo hack test --workspace --each-feature
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
