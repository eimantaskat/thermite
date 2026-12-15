# Partial updates

A `PATCH` request changes only the fields it sends.
Its body has to tell three cases apart: a field left out keeps its value, a field set to `null` clears it, and a field with a value replaces it.
An `Option` cannot: serde reads a missing field and `null` alike as `None`.
`thermite::Patch<T>` holds all three: `Patch::Missing`, `Patch::Null` and `Patch::Value(T)`.

```rust
{{#include ../../../docs_src/src/bin/partial_updates.rs:imports}}

{{#include ../../../docs_src/src/bin/partial_updates.rs:models}}
```

- `description: Patch<String>` may be left out, `null` or a string. `#[serde(default)]` is required: it is what makes a field left out read as `Patch::Missing`, and a `Patch` field without it doesn't compile.
- The field's constraints apply to the value inside: `max_length = 20` checks the string, and `null` is always accepted.
- `name: Option<String>` is a field that can be changed but not cleared: left out and `null` both read as `None` and leave the name as it is.
- `skip_serializing_if` matters only when the model is also written with serde, as the next section shows.

`#[model(default)]` on a `Patch` field doesn't compile, since a field left out already reads as `Patch::Missing`.
`Option<Option<T>>` doesn't compile either, and the error points to `Patch<T>`.

## Applying the change

The handler reads the change and applies only the fields that were sent:

```rust
{{#include ../../../docs_src/src/bin/partial_updates.rs:handler}}
```

`apply_to` leaves the target as it is for `Patch::Missing`, sets it to `None` for `Patch::Null`, and to `Some(value)` for `Patch::Value`.
A `match` on the three variants does the same where a field needs more than that, and `into_option` turns a `Patch<T>` into an `Option<Option<T>>`.

With the item `{"name": "Bolt", "description": "A steel bolt", "price": 0.25, "tax": 0.05}`, this body clears the description and changes the tax:

```json
{"description": null, "tax": 0.1}
```

```json
{"name": "Bolt", "description": null, "price": 0.25, "tax": 0.1}
```

and `{"name": "Hex bolt"}` changes the name alone.

`cargo run -p docs_src --bin partial_updates` runs this page's app.

## Sending a change with serde

When a client, such as a CLI built on the same models, writes the change with serde, `skip_serializing_if = "Patch::is_missing"` leaves out the fields it did not set:

```rust
{{#include ../../../docs_src/src/bin/partial_updates.rs:client}}
```

Writing a `Patch::Missing` field without it fails, instead of sending `null` and clearing the value by mistake.

## When the body is invalid

A value is checked as the type inside the `Patch`, with the field's constraints, and fails with the usual 422:

```json
{"description": "A steel bolt, extra long", "tax": -1}
```

```json
{
  "detail": [
    {
      "type": "string_too_long",
      "loc": ["body", "description"],
      "msg": "String should have at most 20 characters",
      "input": "A steel bolt, extra long",
      "ctx": {"max_length": 20}
    },
    {
      "type": "greater_than_equal",
      "loc": ["body", "tax"],
      "msg": "Input should be greater than or equal to 0",
      "input": -1,
      "ctx": {"ge": 0.0}
    }
  ]
}
```

A value of the wrong type, and a field the model doesn't have, fail as in any other body:

```json
{"tax": "none", "colour": "red"}
```

```json
{
  "detail": [
    {
      "type": "float_type",
      "loc": ["body", "tax"],
      "msg": "Input should be a valid number",
      "input": "none"
    },
    {
      "type": "extra_forbidden",
      "loc": ["body", "colour"],
      "msg": "Extra inputs are not permitted",
      "input": "red"
    }
  ]
}
```

## In the docs

A `Patch` field is not required and is nullable, with its constraints on the type inside:

```json
"ItemChange": {
  "additionalProperties": false,
  "properties": {
    "name": {"anyOf": [{"type": "string"}, {"type": "null"}], "title": "Name"},
    "description": {
      "anyOf": [{"maxLength": 20, "type": "string"}, {"type": "null"}],
      "title": "Description"
    },
    "tax": {"anyOf": [{"minimum": 0, "type": "number"}, {"type": "null"}], "title": "Tax"}
  },
  "title": "ItemChange",
  "type": "object"
}
```

## Where a `Patch` field can be read

Only a JSON body can tell a field left out from `null`.
Reading a model with a `Patch` field from the query, headers, cookies or a form makes adding the route fail, as text never holds `null`.
Returning one as a response fails too, with `RouteError::KeptMissingInResponse`: a response describes the whole resource, as the `Item` above does.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/partial_updates.rs:test}}
```
