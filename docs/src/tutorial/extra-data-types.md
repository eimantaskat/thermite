# Extra data types

Besides text, numbers and booleans, a model can hold dates and times, UUIDs, sets and maps, each checked and refused with a 422 that names what was expected.

## Turning the types on

Dates and UUIDs come from two crates, [chrono](https://docs.rs/chrono) and [uuid](https://docs.rs/uuid), which Thermite supports behind features of the same names.
A [feature](../advanced/features.md) is an optional part of a crate, turned on in `Cargo.toml`, so an app that doesn't use dates never builds chrono:

```toml
[dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["chrono", "uuid"] }
chrono = { version = "0.4", features = ["serde"] }
uuid = { version = "1", features = ["serde"] }
```

Each crate's own `serde` feature lets serde read its types, as `Deserialize` needs.
Dates can come from the [time](https://docs.rs/time) crate instead, behind the `time` feature, as [Dates from the time crate](#dates-from-the-time-crate) shows.

## Dates, times and UUIDs

This page's example takes an item's `Uuid` from the path and a schedule from the body:

```rust
{{#include ../../../docs_src/src/bin/extra_data_types.rs:imports}}

{{#include ../../../docs_src/src/bin/extra_data_types.rs:schedule}}
```

| Type | Holds | Read from |
| --- | --- | --- |
| `Uuid` | a UUID | `a8098c1a-f86e-11da-bd1a-00112444be1e`, also in braces or after `urn:uuid:`, or as 32 hex digits without hyphens, bare only |
| `DateTime<Utc>` or `DateTime<FixedOffset>` | a date and time with its offset | `2032-04-23T10:20:30+02:00` or `2032-04-23T10:20:30.5Z` |
| `NaiveDateTime` | a date and time without an offset | `2032-04-23T10:20:30` |
| `NaiveDate` | a date | `2032-04-23` |
| `NaiveTime` | a time of day | `10:20:30` or `10:20:30.5` |

`DateTime<Utc>` is a moment in UTC: one sent with another offset is converted, so `10:00:00+02:00` becomes `08:00:00Z`.
`DateTime<FixedOffset>` keeps the offset it was sent with.
Each type holds one kind, so a model says which it wants: a `DateTime` refuses a time without its offset, and a `NaiveDateTime` one with it.

Dates and times are read as RFC 3339 writes them, in a body or in a query alike: a `T` between the date and the time, seconds always, a fraction of up to microseconds after a `.`, no leap second `60`, and an offset of `Z` or `+02:00`.
`-00:00`, which RFC 3339 keeps for a local offset that isn't known, answers 422 rather than being read as UTC.
A space or `_` for the `T`, `10:20` without seconds, a date alone and a number of seconds since 1970 each answer 422: a value is read in the one form its type is written in, so nothing that only looks close is guessed at.

Adding a `TimeDelta` to a `DateTime` gives another `DateTime`, and subtracting two gives a `TimeDelta`, so the handler works out when processing starts and how long is left.
`.into()` widens the `u32` into the `i64` that `TimeDelta::seconds` takes; the compiler accepts it because every `u32` fits, where the other way round it would ask for a check.

A request to `PUT /items/a8098c1a-f86e-11da-bd1a-00112444be1e` with

```json
{
  "start_datetime": "2032-04-23T10:00:00+02:00",
  "end_datetime": "2032-04-23T12:00:00Z",
  "process_after_seconds": 1800,
  "repeat_at": "09:30:00"
}
```

answers

```json
{"item_id":"a8098c1a-f86e-11da-bd1a-00112444be1e","start_process":"2032-04-23T08:30:00Z","duration_seconds":12600,"repeat_at":"09:30:00"}
```

A value that doesn't read answers a 422 with an error type saying why.
Sent to `/items/42` with a start without its offset, an end of `"tomorrow"`, `-1` seconds and a time of `"9:30"`, the request answers:

```json
{
  "detail": [
    {
      "type": "uuid_parsing",
      "loc": ["path", "item_id"],
      "msg": "Input should be a valid UUID, invalid length: expected length 32 for simple format, found 2",
      "input": "42",
      "ctx": {"error": "invalid length: expected length 32 for simple format, found 2"}
    },
    {
      "type": "timezone_aware",
      "loc": ["body", "start_datetime"],
      "msg": "Input should have timezone info",
      "input": "2032-04-23T10:00:00"
    },
    {
      "type": "datetime_parsing",
      "loc": ["body", "end_datetime"],
      "msg": "Input should be a valid datetime, invalid character in year",
      "input": "tomorrow",
      "ctx": {"error": "invalid character in year"}
    },
    {
      "type": "greater_than_equal",
      "loc": ["body", "process_after_seconds"],
      "msg": "Input should be greater than or equal to 0",
      "input": -1,
      "ctx": {"ge": 0}
    },
    {
      "type": "time_parsing",
      "loc": ["body", "repeat_at"],
      "msg": "Input should be in a valid time format, invalid character in hour",
      "input": "9:30",
      "ctx": {"error": "invalid character in hour"}
    }
  ]
}
```

The docs give each a `format`:

```json
"start_datetime": {"format": "date-time", "title": "Start Datetime", "type": "string"},
"repeat_at": {
  "anyOf": [{"format": "time", "type": "string"}, {"type": "null"}],
  "title": "Repeat At"
}
```

The path parameter is `{"format": "uuid", "type": "string"}`, and dates are `"format": "date"`.

## Dates from the time crate

The `time` feature reads dates from the [time](https://docs.rs/time) crate, for an app that uses it rather than chrono:

```toml
[dependencies]
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["time"] }
time = "0.3"
```

The feature turns on time's own `serde-human-readable` feature, which gives serde the forms below, so the app's `time` line needs none.
Cargo adds features up across a build, so this changes every time type in the app, not only those in models: in JSON and other text formats, `Date`, `Time`, `OffsetDateTime`, `PrimitiveDateTime`, `UtcOffset`, `Month`, `Weekday` and time's durations are all written as text, such as `2032-04-23` for a `Date` rather than the `[2032, 114]` pair time writes without the feature.
time still reads the old forms in JSON, so values the app stored before keep reading, but what the app writes from then on is in the new form: a program that reads it, such as another service built without the feature, must read that form too.
Binary formats such as bincode are not affected.

```rust
{{#include ../../../docs_src/src/bin/extra_data_types.rs:time}}
```

| Type | Holds | Read from |
| --- | --- | --- |
| `OffsetDateTime` with `#[serde(with = "time::serde::rfc3339")]` | a date and time with its offset | `2032-04-23T10:20:30+02:00` or `2032-04-23T10:20:30.5Z` |
| `Option<OffsetDateTime>` with `#[serde(default, with = "time::serde::rfc3339::option")]` | the same, or nothing when left out or null | as above, or `null` |
| `Date` | a date | `2032-04-23` |

Sent `{"due_on": "2032-04-23", "remind_at": "2032-04-23T09:00:00+02:00"}`, the route answers `{"due_on":"2032-04-23","remind_at":"2032-04-23T07:00:00Z","snoozed_until":null}`, the reminder moved to UTC.

The docs show them as `"format": "date-time"` and `"format": "date"`, and they are read with the same rules as chrono's types above, so a time without its offset, `-00:00`, a leap second or a space for the `T` answers 422.

An `OffsetDateTime` needs the attribute because time's own serde form is not RFC 3339: it writes `2032-04-23 10:20:30.0 +02:00:00`, not the `date-time` format the docs show.
A field of one without the attribute doesn't compile, and the error names the attribute to add.
`#[serde(with = ...)]` takes only these two modules, written with or without a leading `::`; any other module is a compile error, since the docs could not say what it reads.
The `Option` form needs `#[serde(default)]` beside it: serde doesn't fill in `None` for a field read through a module, so without it a client reading the model with serde alone would refuse one left out.
time has no such module for a `Patch`, a `Vec` or a map, so those hold `OffsetDateTime` only through a model of their own, and `PrimitiveDateTime` and `Time` have no schema, as time's serde forms for them are not the ones RFC 3339 writes.

A request is read only in the form above, but time writes some values a request can't hold:

- An `OffsetDateTime` keeps nanoseconds and is written with up to 9 digits after the `.`, while a request is read with up to 6, so a value sent back unchanged can answer 422. Cut it to microseconds before sending it, so every value sent can be read back: `value.replace_microsecond(value.microsecond())` drops the nanoseconds past the last microsecond, and returns a `Result` that is `Ok` whenever the microsecond comes from the value itself.
- RFC 3339 has no form for a year before 0000 or after 9999, nor for an offset with seconds, so sending such an `OffsetDateTime` in a response fails as it is written, and the request answers 500.
  A `Date` before year 0 is written with a sign, such as `-0001-01-01`, which a request can't send back either.

## Integer widths

`process_after_seconds` is a `u32`, which can't be negative or above 4294967295, so `-1` failed with a `greater_than_equal` error.
Every integer type up to 64 bits works the same way, `u8` to `u64` and `i8` to `i64`, `usize` and `isize` too, and the docs show its range:

```json
"process_after_seconds": {
  "maximum": 4294967295,
  "minimum": 0,
  "title": "Process After Seconds",
  "type": "integer"
}
```

`i64`, the usual integer, is shown without a range. A number beyond any 64-bit integer answers 422, so every integer a model holds is bounded.

## Sets and maps

```rust
{{#include ../../../docs_src/src/bin/extra_data_types.rs:collections}}
```

`BTreeSet<String>` is a set of strings: sent as a list, each item checked, and repeats dropped.
`BTreeMap<String, f64>` maps strings to numbers: a JSON object whose keys can be anything and whose values are all checked, an error naming the key it is under, such as `["body", "weights", "nut"]`.

Rust has two of each: `HashSet` and `HashMap` find an entry fastest but keep no order, while `BTreeSet` and `BTreeMap` keep their entries sorted, so the answer comes out the same every time.
Both work in a model.

Sending

```json
{"url": "https://example.com/bolt.png", "tags": ["steel", "bolt", "steel"], "weights": {"bolt": 0.5, "nut": 2}}
```

answers

```json
{"url":"https://example.com/bolt.png","tags":["bolt","steel"],"weights":{"bolt":0.5,"nut":2.0}}
```

The docs mark a set's items as unique, and list a map's values under `additionalProperties`:

```json
"tags": {"default": [], "items": {"type": "string"}, "title": "Tags", "type": "array", "uniqueItems": true},
"weights": {"additionalProperties": {"type": "number"}, "title": "Weights", "type": "object"}
```

A map's keys are always text, since JSON's are, so a map with keys of another type, such as `BTreeMap<i64, f64>`, can't be added.
A set of values from the query, such as `?tags=a&tags=b`, is collected like a `Vec`.

`cargo run -p docs_src --bin extra_data_types` runs this page's app.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/extra_data_types.rs:test}}
```
