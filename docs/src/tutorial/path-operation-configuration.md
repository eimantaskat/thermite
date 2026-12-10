# Route settings in the docs

Beside its path, FastAPI's decorator takes what the docs show of a route: its tags, a summary, a description and more.
The route attributes take the same settings after the path.
They need no feature, but only the `openapi` feature's document shows them; without it a route keeps them and answers as it would with it.

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:imports}}
```

`cargo run -p docs_src --bin path_operation_configuration` runs this page's app.

## Tags

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:tags}}
```

`tags("items")` is FastAPI's `tags=["items"]`: Swagger UI shows the route under each of its tags.
A route in a [router](bigger-applications.md) with tags of its own is listed with the router's first, then the route's.
[Metadata and docs URLs](metadata.md#metadata-for-tags) shows how to describe a tag.

## Summary, description and the doc comment

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:doc_comment}}
```

FastAPI reads a handler's docstring as the route's description, and Thermite reads its `///` doc comment the same way.
The docs show it as Markdown, so the list above is a list there too:

```json
"description": "Create an item with all the information:\n\n- **name**: each item must have a name\n- **description**: a long description\n- **price**: required"
```

The lines lose the indentation they share, as rustdoc's do, so an indented line keeps what it has beyond the others, and the blank lines around the text are dropped.
A `/** */` block comment is read as rustdoc reads it too: when every line starts with a `*` in the same column, that column is left out before the lines are unindented.
Only text written in the source counts: a doc comment read from a file with `#[doc = include_str!(...)]` isn't in the docs, so such a handler takes `description = "..."`.
`description = "..."` replaces the doc comment, for a handler whose doc comment is meant for rustdoc only.
FastAPI cuts a docstring at a `\f`; there is no such cut here, so what the docs shouldn't show stays out of the doc comment, or `description` stands in for it.

`summary = "Create an item"` replaces the summary made from the handler's name, `Create Item` here.

## Response description

`response_description = "The created item"` describes the route's own success in place of `Successful Response`, here the 201 that `status = 201` lists:

```json
"201": {
  "description": "The created item",
  ...
}
```

It describes only that response, not the ones `responses(...)` lists, as in FastAPI.

## Deprecating a route

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:deprecated}}
```

A handler marked with Rust's `#[deprecated]` is listed with `"deprecated": true`, as FastAPI's `deprecated=True` lists it, and Swagger UI shows it struck through.
The route is still served, and `routes![read_elements]` raises no warning, since the route is no use of the function of its own.
Rust's warning still meets code that calls `read_elements()` directly, as a test might.

## Operation id and leaving a route out

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:advanced}}
```

`operation_id = "..."` replaces the id made from the handler's name, path and method, `read_products_products__get` here; a client generated from the schema names its function after it.
Each id must be unique across the app, as OpenAPI asks: two routes with the same id, given or made, such as `/a-b` and `/a_b` without names, which both make `a_b_get`, stop the app starting with `OpenApiError::DuplicateOperationId`, naming both routes, since a generated client couldn't tell them apart.

`include_in_schema = false` leaves the route out of the docs, as in FastAPI: `/health` still answers, but `/openapi.json` doesn't list it, nor the models it alone uses.

A WebSocket route is never in the docs, as in FastAPI, so `#[websocket]` takes none of these settings, and its doc comment stays rustdoc's.

## A route built by hand

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:by_hand}}
```

The attributes call these methods of `Route`, which a route built with `Route::new`, such as one for a closure, calls itself: `.tag`, `.summary`, `.description`, `.response_description`, `.operation_id`, `.deprecated()` and `.excluded_from_schema()`.

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:app}}
```

## Testing it

```rust
{{#include ../../../docs_src/src/bin/path_operation_configuration.rs:test}}
```
