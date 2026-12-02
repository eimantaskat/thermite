# Form data

An HTML form sends its fields as `application/x-www-form-urlencoded`, not as JSON.
`Form` reads such a body into a model, as `Annotated[Model, Form()]` does in FastAPI:

```rust
{{#include ../../../docs_src/src/bin/request_forms.rs:imports}}

{{#include ../../../docs_src/src/bin/request_forms.rs:login}}
```

The routes are listed in `app()`, and `main` is the same as in [First steps](first-steps.md):

```rust
{{#include ../../../docs_src/src/bin/request_forms.rs:app}}
```

`cargo run -p docs_src --bin request_forms` runs this page's app.

Sending `username=ada&password=secret&remember=true` answers:

```json
{"username":"ada","remember":true}
```

A wrong password answers 400:

```json
{"detail":"Incorrect password"}
```

Each field of the model is a field of the form.
The values arrive as text and are read as query parameters are, so `remember=true` is `true`, a `Vec` field takes every value of a repeated field, and any other field sent twice answers 422 with `"type": "multiple_values"`.
A browser sends a checked checkbox as `on` unless it has a `value`, so a checkbox read into a `bool` is written `<input type="checkbox" name="remember" value="true">`; `on` answers 422. A hidden `remember=false` field before the checkbox, so that an unchecked box still sends a value, answers 422 `multiple_values` once the box is checked; give the field a default instead, `#[model(default = false)]`.
A field left out, or sent empty, is missing, and a field the model doesn't have is [refused](#forbid-extra-form-fields) when the model has `deny_unknown_fields`.
The form comes as `application/x-www-form-urlencoded` or, with the `multipart` feature, `multipart/form-data`, as a browser sends it; a body under another `Content-Type`, or none, answers 415, and one with a bad percent escape or that isn't UTF-8 answers 400.

A missing field is a 422 at `["body", "password"]`, whose `input` is what the form did send:

```json
{"detail":[{"type":"missing","loc":["body","password"],"msg":"Field required","input":{"username":"ada"}}]}
```

The docs list the body under its content type:

```json
"requestBody": {
  "content": {
    "application/x-www-form-urlencoded": {
      "schema": {"$ref": "#/components/schemas/Login"}
    }
  },
  "required": true
}
```

With Thermite's `multipart` feature, `Form` also reads a `multipart/form-data` body, which a form with a file input sends, and [Request files](request-files.md) covers that. Without it, such a body answers 415, `Unsupported Media Type. Expected application/x-www-form-urlencoded.`, as [Cargo features](../advanced/features.md) explains.

## Forbid extra form fields

serde's `#[serde(deny_unknown_fields)]` on the model refuses the fields it doesn't have, as `model_config = {"extra": "forbid"}` does in FastAPI, and as the [request body](body.md) does:

```rust
{{#include ../../../docs_src/src/bin/request_forms.rs:forbid}}
```

Sending `username=ada&email=ada@example.com&admin=yes` answers 422, one error for each field the model doesn't have, after the errors of its own fields:

```json
{"detail":[{"type":"extra_forbidden","loc":["body","admin"],"msg":"Extra inputs are not permitted","input":"yes"}]}
```

The docs list the model with `"additionalProperties": false`.
With `#[model(unknown_fields = "ignore")]` in its place, the fields the model doesn't have are dropped, as FastAPI's default does.

## Differences from FastAPI

FastAPI also lets each field be its own parameter, `username: str = Form()`.
In Thermite the fields are always gathered in one model.

A request has only one body, so a handler takes a `Form` or a `Json`, not both.
A route that asks for both is an error when it is added:

```text
`/both` declares more than one body
```

## Testing it

```rust
{{#include ../../../docs_src/src/bin/request_forms.rs:test}}
```

`.form(...)` sends the pairs urlencoded, as a browser would.
