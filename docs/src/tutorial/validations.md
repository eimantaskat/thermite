# Validations

Pydantic's `Field(gt=0, max_length=50)` and FastAPI's `Query(min_length=3)` and `Path(le=1000)` put limits on a value beyond its type.
In Thermite the same limits go in `#[model(...)]` on a field, under the same names, whether the model is read from the query, the path, a header or the body.

## Strings in the query

FastAPI's example takes an optional `q` of 3 to 50 characters that matches a pattern:

```rust
{{#include ../../../docs_src/src/bin/validations.rs:imports}}

{{#include ../../../docs_src/src/bin/validations.rs:query}}
```

`/items?q=fixedquery` answers:

```json
{"items":[{"item_id":"Foo"},{"item_id":"Bar"}],"q":"fixedquery"}
```

`/items?q=fq` is too short, and answers 422 with Pydantic's error for it:

```json
{
  "detail": [
    {
      "type": "string_too_short",
      "loc": ["query", "q"],
      "msg": "String should have at least 3 characters",
      "input": "fq",
      "ctx": {"min_length": 3}
    }
  ]
}
```

and `/items?q=nonfixedquery` doesn't match:

```json
{
  "type": "string_pattern_mismatch",
  "loc": ["query", "q"],
  "msg": "String should match pattern '^fixedquery$'",
  "input": "nonfixedquery",
  "ctx": {"pattern": "^fixedquery$"}
}
```

On an `Option` field the limits apply to the value inside it, so a missing `q` is still fine.
A length counts characters, not bytes, so `"é"` is one character long, as in Python.

A pattern is searched for anywhere in the text, as Pydantic searches for it, so `^` and `$` are what make it match the whole.
Its syntax is that of the [regex](https://docs.rs/regex) crate, which Pydantic itself uses for patterns, so a pattern matches the same text in both; `\d` matches any digit, as in Python, not only `0` to `9`.
Patterns need Thermite's `regex` feature, which builds that crate, so this page's app turns it on; without it `#[model(pattern = ...)]` doesn't compile, as [Cargo features](../advanced/features.md) explains:

```toml
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["regex"] }
```

## Numbers in the path and query

```rust
{{#include ../../../docs_src/src/bin/validations.rs:numbers}}
```

`/items/0?size=10.5` breaks both limits:

```json
{
  "detail": [
    {
      "type": "greater_than",
      "loc": ["path", "item_id"],
      "msg": "Input should be greater than 0",
      "input": "0",
      "ctx": {"gt": 0}
    },
    {
      "type": "less_than",
      "loc": ["query", "size"],
      "msg": "Input should be less than 10.5",
      "input": "10.5",
      "ctx": {"lt": 10.5}
    }
  ]
}
```

| Pydantic | Thermite | For |
| --- | --- | --- |
| `gt=0`, `ge=0` | `#[model(gt = 0)]`, `#[model(ge = 0)]` | integers and numbers: greater than, or equal to |
| `lt=10`, `le=10` | `#[model(lt = 10)]`, `#[model(le = 10)]` | integers and numbers: less than, or equal to |
| `multiple_of=5` | `#[model(multiple_of = 5)]` | integers and numbers |
| `min_length=3`, `max_length=50` | `#[model(min_length = 3, max_length = 50)]` | strings, lists, sets and maps |
| `pattern="^a"` | `#[model(pattern = "^a")]` | strings |

A limit is any expression of a number, such as `0`, `0.5` or a constant, and a number field takes an integer limit too, as `gt = 0` on an `f64`.
On an integer the limit must be a whole number.
A number counts as a multiple when it is within a billionth of one, as in Pydantic, so `0.3` is a multiple of `0.1` despite how floats round.

A `u8` already can't be above 255, and a limit inside that range narrows it: `#[model(le = 100)] quantity: u8` refuses 300 with "less than or equal to 100".

## Fields of a body

The same settings work on a body's fields, beside `default`:

```rust
{{#include ../../../docs_src/src/bin/validations.rs:body}}
```

`PUT /items/5` with a negative price and six tags answers:

```json
{
  "detail": [
    {
      "type": "greater_than",
      "loc": ["body", "price"],
      "msg": "Input should be greater than 0",
      "input": -3,
      "ctx": {"gt": 0.0}
    },
    {
      "type": "too_long",
      "loc": ["body", "tags"],
      "msg": "List should have at most 5 items after validation, not 6",
      "input": ["a", "b", "c", "d", "e", "f"],
      "ctx": {"field_type": "List", "max_length": 5, "actual_length": 6}
    }
  ]
}
```

The limit of a number field is reported as a float, `{"gt": 0.0}`, as Pydantic reports it.
A set counts each item once, after its items are validated, so `["a", "a"]` is one item long; a set or map past its `max_length` reports `"actual_length": null` and "not more", since Pydantic stops counting there, and does so even when some of its items failed.

The default is checked against the limits too, and a default outside them makes `app()` return an error, where Pydantic only checks a default when asked to.

### Passwords

`password` marks a string field as one, beside its limits:

```rust
{{#include ../../../docs_src/src/bin/validations.rs:password}}
```

The docs show the field with `"format": "password"`, so Swagger UI hides what is typed, and an error echoes it as `"**********"`, so a password sent with a mistake doesn't end up in a client's logs:

```json
{"detail": [{"type": "string_too_short", "loc": ["body", "password"], "msg": "String should have at least 8 characters", "input": "**********", "ctx": {"min_length": 8}}]}
```

It is checked as any other string; on a field that isn't a string, such as an `i64`, `app()` returns a `RouteError::InvalidConstraint`.

`cargo run -p docs_src --bin validations` runs this page's app.

## Where a limit doesn't fit

A limit that can't apply, such as `max_length` on a `bool` or `gt = 0.5` on an integer, or a pattern that isn't a valid regular expression or comes without the `regex` feature, makes `app()` return a `RouteError::InvalidConstraint` naming the field:

```text
query parameter of `/flags` has an invalid constraint: `max_length` of `active` applies only to strings, lists, sets and maps
```

Pydantic raises the same mistakes when the class is defined.
Here the derive can't tell them apart from valid ones, since a macro sees a field's type only as its name, so they surface when the route is added, which in practice is at startup or in the first test.

## In the docs

Each limit appears beside its type, under JSON Schema's name for it:

```json
"q": {
  "anyOf": [
    {"maxLength": 50, "minLength": 3, "pattern": "^fixedquery$", "type": "string"},
    {"type": "null"}
  ],
  "title": "Q"
},
"item_id": {"exclusiveMinimum": 0, "maximum": 1000, "title": "Item Id", "type": "integer"}
```

`gt` and `lt` become `exclusiveMinimum` and `exclusiveMaximum`, `ge` and `le` `minimum` and `maximum`, and `multiple_of` `multipleOf`.
A length is `minLength` and `maxLength` on a string, `minItems` and `maxItems` on a list or set, and `minProperties` and `maxProperties` on a map.

## The app

```rust
{{#include ../../../docs_src/src/bin/validations.rs:app}}
```

## Testing it

```rust
{{#include ../../../docs_src/src/bin/validations.rs:test}}
```
