# Query parameters

Query parameters, the `key=value` pairs after the `?` in a URL, are declared the same way as path parameters, with `Query` in place of `Path`:

```rust
{{#include ../../../docs_src/src/bin/query_params.rs:imports}}

{{#include ../../../docs_src/src/bin/query_params.rs:paging}}
```

`#[model(default = 0)]` gives the field a default.
So [http://127.0.0.1:8000/items](http://127.0.0.1:8000/items) answers:

```json
{"skip":0,"limit":10}
```

and `/items?skip=20` answers `{"skip":20,"limit":10}`.

`Paging` derives both `Deserialize`, to be read from the request, and `Serialize`, to be sent back as JSON.
Each direction is its own trait, and a type implements only the ones it needs.

`cargo run -p docs_src --bin query_params` runs this page's app.

## Optional parameters

A field of type `Option<String>` may be left out:

```rust
{{#include ../../../docs_src/src/bin/query_params.rs:optional}}
```

`Option<T>` is a value that may be missing: either `Some(value)` or `None`.
Rust has no `null`, so the type says whether a value can be missing, and the compiler makes the handler deal with `None` before using it.
A query parameter can't be `null`, so `#[model(default = 5)]` on an `Option<i64>` field acts as a plain default here: a missing parameter is `Some(5)`, and the field is never `None`.

This handler reads `item_id` from the path and `q` and `short` from the query, each from the struct it belongs to.
`/items/foo` answers:

```json
{"item_id":"foo","q":null,"description":"This is an amazing item that has a long description"}
```

and `/items/foo?q=bar&short=true` answers:

```json
{"item_id":"foo","q":"bar","description":null}
```

`None` becomes `null` in JSON.

`#[model(default)]`, without a value, uses the type's empty value: `false`, `0`, `""` or an empty list.

## Booleans and numbers

A `bool` is read from `true` or `1`, and from `false` or `0`.
Anything else is a 422 with `"type": "bool_parsing"`, including `True`, `yes` and `on`: a value is read only in the form its type is written in, so a misspelt word is never taken for a boolean; an HTML checkbox sends `on` unless it is given `value="true"`.
Numbers are read with JSON's grammar, so `+4`, `04` and ` 4` answer 422 too.

A number is read as JSON writes it: `?limit=10` and `?price=2.5e1` work, while `+10`, `010`, ` 10` and, for an integer, `10.0` answer 422.

## Required parameters

A field with neither a default nor `Option` is required:

```rust
{{#include ../../../docs_src/src/bin/query_params.rs:required}}
```

`/search` without `needy` answers 422:

```json
{"detail":[{"type":"missing","loc":["query","needy"],"msg":"Field required","input":null}]}
```

## Lists

A `Vec<String>` field reads every value of a repeated parameter, and `#[model(default)]` makes it `[]` when there is none.
A field of one value sent twice, `/search?needy=x&needy=y`, answers 422 with `"type": "multiple_values"` and both values as its `input`: picking one would hide a client's mistake, and two parts of a stack picking differently could slip a value past a check.
`/search?needy=x&tags=a&tags=b` answers:

```json
{"needy":"x","tags":["a","b"]}
```

A `Vec` is a growable list holding values of one type.

## Unknown parameters

`Paging` has `#[serde(deny_unknown_fields)]`, which refuses a query parameter that nothing on the route declares, so a misspelt parameter is reported rather than dropped.
`/items?skip=20&limt=5` answers 422, one error for each such parameter after the errors of the declared ones:

```json
{"detail":[{"type":"extra_forbidden","loc":["query","limt"],"msg":"Extra inputs are not permitted","input":"5"}]}
```

A parameter is known when any query model the route reads declares it, a dependency's included, or when a security scheme reads an API key under that name.
With `#[model(unknown_fields = "ignore")]` on every query model of a route, unknown parameters are dropped.

## The app

The routes are listed in `app()`, and `main` is the same as in [First steps](first-steps.md):

```rust
{{#include ../../../docs_src/src/bin/query_params.rs:app}}
```

## Renaming

The fields follow serde's names, so `#[serde(rename = "item-query")]` on a field, or `#[serde(rename_all = "camelCase")]` on the struct, changes the name the request uses and the name the docs show.
Serde attributes that change how a value is read, such as `default` or `alias`, are refused at compile time; `#[model(default = ...)]` is the way to give a default.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/query_params.rs:test}}
```
