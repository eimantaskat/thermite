# thermite

[![CI](https://github.com/eimantaskat/thermite/actions/workflows/ci.yml/badge.svg)](https://github.com/eimantaskat/thermite/actions/workflows/ci.yml)

A FastAPI-style web framework with a Rust core, usable from Rust.

## Status

An experimental project in an early state. Not ready for real use, and the API will change.

## Documentation

- [User guide](https://eimantaskat.github.io/thermite/): from first steps to deployment, for FastAPI and Python users
- [API reference](https://eimantaskat.github.io/thermite/api/thermite/): every public type, trait and macro

## Layout

| Crate | Purpose |
| --- | --- |
| `thermite-core` | The runtime: server, routing, validation, errors and OpenAPI, all driven by route descriptions as plain data |
| `thermite` | Rust front-end that turns Rust handlers into route descriptions |
| `thermite-macros` | The derive and route attribute macros, re-exported by `thermite` |

## Development

The toolchain is pinned in `rust-toolchain.toml`, so `rustup` installs the right version on first use.

```sh
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all --check
cargo doc --no-deps -p thermite --open                     # the API reference
cargo llvm-cov --workspace --all-features --summary-only   # needs cargo-llvm-cov
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
