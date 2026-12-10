# Request body

A client sends data to an API in the request body, usually as JSON.
The body's shape is a struct that derives [`Model`](../api/thermite/derive.Model.html):

```rust
{{#include ../../../docs_src/src/bin/body.rs:imports}}

{{#include ../../../docs_src/src/bin/body.rs:model}}
```

This is the counterpart of a Pydantic model:

```python
class Item(BaseModel):
    name: str
    description: str | None = None
    price: float
    tax: float | None = None
```

`name` and `price` are required; `description` and `tax` may be left out, and are then `None`.
`#[model(default = 5)]` on an `Option<i64>` field is Pydantic's `x: int | None = 5`: a missing field takes the default, while `null` is `None`, and the docs show the field as an `anyOf` of its type and `null`, with its `default`.

`#[serde(deny_unknown_fields)]` refuses a field the model doesn't have, like Pydantic's `extra="forbid"`.
Every model read from a body, a form or a query says what it does with such fields: this attribute refuses them, and `#[model(unknown_fields = "ignore")]` drops them.
A model that says neither, even one inside another, makes adding a route that reads it fail with `RouteError::UnknownFieldsNotChosen`; a model only ever sent needs neither.
Refusing is the closed choice, so a misspelt field answers 422 instead of being dropped without a word, and serde refuses the field too, so the body is still read straight into the struct.

The handler asks for it wrapped in `Json`:

```rust
{{#include ../../../docs_src/src/bin/body.rs:create}}
```

`Json` works both ways: as an argument it reads the body, and as the return type it writes one.
`cargo run -p docs_src --bin body` runs this page's app.

## What Thermite does with it

Sending this to `POST /items`:

```json
{"name": "Foo", "price": 45.2}
```

answers:

```json
{"name":"Foo","description":null,"price":45.2,"tax":null}
```

Thermite reads the body as JSON, checks it against the model, and only then builds the `Item` and calls the handler.
The request says it is JSON with `Content-Type: application/json`, which `curl --json` sends and a browser's `fetch` sends when its `headers` say so; a body without it answers 415 `{"detail": "Unsupported Media Type. Expected application/json."}`, and an empty body is a missing one.
A body that doesn't fit is answered with every problem at once:

```json
{"description": "A very nice Item", "price": "cheap"}
```

```json
{
  "detail": [
    {
      "type": "missing",
      "loc": ["body", "name"],
      "msg": "Field required",
      "input": {"description": "A very nice Item", "price": "cheap"}
    },
    {
      "type": "float_type",
      "loc": ["body", "price"],
      "msg": "Input should be a valid number",
      "input": "cheap"
    }
  ]
}
```

A JSON value keeps its type: a number sent as a string, such as `"45.2"`, answers 422 with `"type": "float_type"`, where Pydantic's default mode would read it as a number ([differences](../learn/differences.md#strict-input)).
With `deny_unknown_fields`, a field the model doesn't have answers 422 with `"type": "extra_forbidden"`, one error for each after the errors of the model's own fields, as [Form data](request-forms.md#forbid-extra-form-fields) shows for a form.
An object that repeats a key, such as `{"name": "Foo", "name": "Bar"}`, answers 422 with `"type": "json_invalid"` and `duplicate key` as its `error`, where Python's JSON parser keeps the last one.

A body that isn't valid JSON is reported with the position where it breaks:

```json
{"name": "Foo",}
```

```json
{
  "detail": [
    {
      "type": "json_invalid",
      "loc": ["body", 15],
      "msg": "JSON decode error",
      "input": {},
      "ctx": {"error": "trailing comma"}
    }
  ]
}
```

The `ctx.error` message comes from the Rust JSON parser, so it is worded differently from Python's.

## An optional body

Taking `Option<Json<Item>>` instead of `Json<Item>` makes the body optional, FastAPI's `item: Item | None = None`: an empty body gives `None`, whatever its `Content-Type`.
A body that is sent is read as a required one is, so one that isn't JSON answers 415 or 422 as above.
A `null` body answers 422, as any other value that isn't an `Item` would, where FastAPI reads it as `None` ([differences](../learn/differences.md#types-and-validation)): leaving the body out is how a client sends none.
The docs leave `required` out of the request body, as FastAPI does.
A route that reads the same body as required in one place, such as a dependency, and as optional in another can't be added.

A body that may be `null` is `Json<Option<Item>>`: the body is still required, and `null` gives `None`.
The docs show it as `anyOf` the `Item` and `null`.
An `Option` inside the body, such as `Vec<Option<i64>>`, is read the same way, and a value that isn't null is checked as the inner type, with that type's errors only.

Only an extractor that can be absent can be taken as an `Option`: the body, [a security scheme](security.md), and [a value from a middleware](../advanced/using-request-directly.md#a-value-from-a-middleware).
A parameter is made optional by its field, as [Query parameters](query-params.md#optional-parameters) shows, so `Option<Query<T>>` doesn't compile.

## In the docs

The model is listed once under `components.schemas`, and every route that uses it refers to it there:

```json
"Item": {
  "additionalProperties": false,
  "properties": {
    "name": {"title": "Name", "type": "string"},
    "description": {
      "anyOf": [{"type": "string"}, {"type": "null"}],
      "title": "Description"
    },
    "price": {"title": "Price", "type": "number"},
    "tax": {
      "anyOf": [{"type": "number"}, {"type": "null"}],
      "title": "Tax"
    }
  },
  "required": ["name", "price"],
  "title": "Item",
  "type": "object"
}
```

It has the shape FastAPI writes for the same Pydantic model, so tools that read FastAPI's docs read these too.
Three details differ: Thermite adds `"additionalProperties": false`, since the model refuses fields it doesn't have; FastAPI adds `"default": null` to the optional fields, and since `Item` is both read and returned here, it lists the model twice, as `Item-Input` and `Item-Output`.

## Path, query and body together

A handler can ask for each of them:

```rust
{{#include ../../../docs_src/src/bin/body.rs:update}}
```

`PUT /items/5?q=x` with `{"name": "Foo", "price": 45.2}` answers:

```json
{"item_id":5,"q":"x","item":{"name":"Foo","description":null,"price":45.2,"tax":null}}
```

FastAPI decides where a parameter comes from by its type and name; here the wrapper says it, so `Path`, `Query` and `Json` can come in any order.
A route has at most one body: two `Json` arguments make `app()` return an error.

Both routes are listed in `app()`, and `main` is the same as in [First steps](first-steps.md):

```rust
{{#include ../../../docs_src/src/bin/body.rs:app}}
```

Limits on a field, such as Pydantic's `Field(gt=0)` and `max_length`, go in `#[model(...)]`, as [Validations](validations.md) shows.

## Testing it

`TestRequest::json` sends a value as the JSON body, so the test builds an `Item` rather than writing the JSON by hand:

```rust
{{#include ../../../docs_src/src/bin/body.rs:test}}
```
