# Header and cookie parameters

Headers and cookies are read like path and query parameters, with `Header` and `Cookie`:

```rust
{{#include ../../../docs_src/src/bin/header_cookie_params.rs:imports}}

{{#include ../../../docs_src/src/bin/header_cookie_params.rs:models}}
```

```rust
{{#include ../../../docs_src/src/bin/header_cookie_params.rs:handler}}
```

The route is listed in `app()`, and `main` is the same as in [First steps](first-steps.md):

```rust
{{#include ../../../docs_src/src/bin/header_cookie_params.rs:app}}
```

`cargo run -p docs_src --bin header_cookie_params` runs this page's app.

## Underscores become hyphens

Header names are written with hyphens, `User-Agent`, which a Rust field name can't hold.
So the field `user_agent` reads the header `user-agent`, and header names are compared without regard to case.
The docs list the header as `user-agent`.

Cookies keep their names as written: `ads_id` reads the cookie `ads_id`.

A cookie's value arrives as the browser sent it, with no percent-decoding: `a%20b` reads as `a%20b`.
Only a value in double quotes is unquoted, with its `\"` and `\073` escapes turned back into characters, the form [`set_cookie`](../advanced/response-parts.md#cookies) writes, so a value the app set comes back unchanged.
Decoding anything more would be a guess at an encoding the cookie may not use, and would change a value holding a `%` of its own; an app that stores other text in a cookie encodes and decodes it itself, and a `pattern` on the field refuses a value that isn't in its form.

## Repeated headers

A `Vec<String>` field reads every value of a header sent more than once.
A field of one value refuses a header sent twice, and a cookie set twice in the `Cookie` header, with a 422 `multiple_values`: picking one of the two would hide a client's mistake, and two parts of a stack picking differently could slip a value past a check.
A request with

```text
User-Agent: curl/8.5.0
X-Token: foo
X-Token: bar
Cookie: theme=dark; ads_id=abc
```

answers:

```json
{"user_agent":"curl/8.5.0","x_token":["foo","bar"],"ads_id":"abc"}
```

The `theme` cookie isn't a field, so it's ignored.
Header and cookie models always drop the headers and cookies they don't have, since browsers, proxies and other sites' scripts add many that no route declares, so they need no choice; the models here write `#[model(unknown_fields = "ignore")]` to say so.
A model with `#[serde(deny_unknown_fields)]` read as headers or cookies stops the app starting, rather than have its setting ignored.
A request with none of them answers:

```json
{"user_agent":null,"x_token":[],"ads_id":null}
```

A required header or cookie that is missing is a 422 at `["header", "x-token"]` or `["cookie", "session_id"]`.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/header_cookie_params.rs:test}}
```
