# Cargo features

A feature is an optional part of a crate, turned on in `Cargo.toml`.
Every feature of Thermite is off unless the app turns it on, so an app builds only the parts it uses and none of the crates behind the rest:

```toml
[dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["gzip", "regex"] }
```

| Feature | What it adds | Crate it builds |
|---|---|---|
| `chrono` | Dates and times in models, [Extra data types](../tutorial/extra-data-types.md) | chrono |
| `gzip` | `GZipMiddleware`, [Middleware](../tutorial/middleware.md#gzip) | flate2 |
| `regex` | A field's `pattern`, [Validations](../tutorial/validations.md#strings-in-the-query) | regex |
| `uuid` | UUIDs in models, [Extra data types](../tutorial/extra-data-types.md) | uuid |

Each page whose code needs a feature says which.
The API reference on docs.rs marks each item that needs one.

## Without a feature

Code that uses a part whose feature is off doesn't compile, or the app doesn't start; it never runs without it.

- Without `gzip`, `GZipMiddleware` doesn't exist, so `use thermite::GZipMiddleware` is a compile error.
- Without `regex`, `#[model(pattern = "...")]` is a compile error: "`pattern` needs thermite's `regex` feature". A pattern written by hand with `Schema::pattern` makes adding the route fail with `RouteError::InvalidConstraint`, the reason "`pattern` needs the `regex` feature".
- Without `chrono` or `uuid`, a model with a date or a UUID doesn't compile, as the type has no schema.

`Schema::exact("password")` needs no feature: it accepts that one string, and the docs and a 422 show it as the pattern `^password$`, as FastAPI's `pattern="^password$"` does.
The OAuth2 login forms check `grant_type` this way, so [Security](../tutorial/security.md) needs no feature.
