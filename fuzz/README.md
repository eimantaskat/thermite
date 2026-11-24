# Fuzzing

Targets for [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), which feed random input to the request parsers on top of the property tests.
Each sends a request through the public `TestClient` to one app, with a route for each kind of input, and fails on any 500, on a response whose body fails or on a redirect loop.
A panic in the app aborts the run as a crash, since libFuzzer catches it before the server can answer 500.

| Target | What it varies |
| --- | --- |
| `query` | The query string of a route with a query model |
| `path` | The whole path: route matching, percent-decoding, the static files mount |
| `headers` | Header and cookie parameters, as raw bytes |
| `form` | An urlencoded body |
| `multipart` | A multipart body after a fixed boundary |
| `json` | A JSON body |
| `range` | The `Range` and `If-Range` headers of a static file |

This crate is its own workspace, on the nightly in `rust-toolchain.toml`, since cargo-fuzz needs nightly's sanitizer flags.
It runs on Linux, or WSL on Windows; CI only formats and lints it, on the stable toolchain, so it keeps compiling.
libFuzzer is C++, built along with the targets, so it needs a C++ compiler such as `g++`.

```sh
sudo apt install g++
cargo install cargo-fuzz
cd fuzz
cargo test
cargo fuzz run query -- -max_total_time=300
```

`cargo test` checks that each route answers a valid request, so no target fuzzes only the router's 404.

`cargo fuzz list` names the targets.
An input that fails is saved under `artifacts/<target>/`, and `cargo fuzz run <target> <file>` runs it again; a new regression test for the bug starts from it.
