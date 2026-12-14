# Fuzzing

Targets for [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), which feed random input to the request parsers on top of the property tests.
Each sends a request through the public `TestClient` to one app, with a route for each kind of input, and fails on any 500, on a response whose body fails or on a redirect loop.
`json_body` instead calls the core's JSON parsing and validation directly, through a module that only exists with the `fuzzing` cfg cargo-fuzz sets, which `.cargo/config.toml` sets here too.
A panic in the app aborts the run as a crash, since libFuzzer catches it before the server can answer 500.

| Target | What it varies |
| --- | --- |
| `query` | The query string of a route with a query model |
| `path` | The whole path: route matching, percent-decoding, the static files mount |
| `headers` | Header and cookie parameters, as raw bytes |
| `form` | An urlencoded body |
| `multipart` | A multipart body after a fixed boundary |
| `json` | A JSON body |
| `json_body` | A JSON body without a request: the core's parser against serde_json, its two parsers against each other, and what the body decoder reads against what validation accepts |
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

The `arbitrary-precision` feature turns on serde_json's `arbitrary_precision`, which any crate in an app's build can turn on and which changes how numbers are read:

```sh
cargo fuzz run json_body --features arbitrary-precision -- -max_total_time=300
```

`cargo test` checks that each route answers a valid request and that each model of `json_body` is read from a valid body, so no target fuzzes only refusals.

`cargo fuzz list` names the targets.
An input that fails is saved under `artifacts/<target>/`, and `cargo fuzz run <target> <file>` runs it again; a new regression test for the bug starts from it.
