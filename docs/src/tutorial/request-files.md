# Request files

A form with a file input sends a `multipart/form-data` body.
An `UploadFile` field in a `Form` model reads a file from it, as FastAPI's `UploadFile` does.
Multipart forms need Thermite's `multipart` feature, which builds the multer crate, so this page's app turns it on; without it `UploadFile` doesn't exist, as [Cargo features](../advanced/features.md) explains:

```toml
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["multipart"] }
```

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:imports}}

{{#include ../../../docs_src/src/bin/request_files.rs:upload}}
```

An `UploadFile` gives the file's `filename()`, its `content_type()` if the client sent one, its `size()` in bytes, and its `content()`.
Uploading `notes.txt`, holding `hello`, answers:

```json
{"filename":"notes.txt","content_type":"text/plain","size":5}
```

`size()` is a `usize`, Rust's type for sizes and indexes, which a model can hold as it is; the docs list it as an integer from 0 up to the largest `usize`.

`content_type()` returns an `Option<&str>`, borrowed from the file, and `.map(str::to_owned)` turns it into an `Option<String>` the response owns.

The docs write the field as a file:

```json
"file": {
  "type": "string",
  "contentMediaType": "application/octet-stream",
  "title": "File"
}
```

and list the body under `multipart/form-data`:

```json
"multipart/form-data": {
  "schema": {"$ref": "#/components/schemas/Upload"}
}
```

FastAPI lists a form model with files under `application/x-www-form-urlencoded`, which no client could send a file in.

## Text fields, many files, and no file

A model can mix text fields with files, hold a list of files, or make a file optional:

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:many}}
```

Sending `title=June` with two `attachments` answers:

```json
{"title":"June","attachments":[{"filename":"a.csv","content_type":"text/csv","size":3},{"filename":"b.csv","content_type":"text/csv","size":5}],"cover":null}
```

and `title=July` alone answers:

```json
{"title":"July","attachments":[],"cover":null}
```

`report.attachments.iter().map(Uploaded::of).collect()` goes over the files, turns each into an `Uploaded`, and gathers them in a `Vec`, which `collect` knows to build from the field's type.
`.as_ref()` on the `Option` borrows the file inside, since `Uploaded::of` takes a reference, `&UploadFile`.

The routes are listed in `app()`, `upload_video` among them, shown under [Size limit](#size-limit):

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:app}}
```

`cargo run -p docs_src --bin request_files` runs this page's app.

## Size limit

Files are held in memory, so two limits bound an upload.
A file is at most 1 MiB, and a body at most 2 MiB, the server's body limit; past either the request is answered with a 413, a file with `{"detail":"File exceeded maximum size of 1024KB."}`.
A route that takes larger files raises both for itself: `input_limits` sets the file's limit, and `body_limit` the body's, with room beside the file for the form's other fields:

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:limits}}
```

The server learns which route a request is for before it reads the body, so `body_limit` can be larger than the server's own, and every other route keeps the server's, 2 MiB by default.
The body is still read whole, in memory, before any dependency runs, so a large limit lets any client that reaches the route send that much; and it must arrive within the server's [body read timeout](../advanced/server-settings.md#requests), 30 seconds for every route, which a large limit may need raised.
`input_limits` changes only the limits it sets, here the file size: the route keeps every other limit the app sets with `App::input_limits`, and the default for the rest.
`Route::body_limit` and `Route::input_limits` do the same for a route built without the attribute, and [`Router`](bigger-applications.md) has both for every route in it.
`App::input_limits` and `Server::with_body_limit` set them for every route at once.

`InputLimits` also bounds how many files and fields a form holds, 1,000 of each, and how large a text field is, 1 MiB; [Defaults and limits](../advanced/defaults-and-limits.md#forms-and-files) lists them all.

FastAPI's `UploadFile` keeps a large file on disk instead; Thermite doesn't do that yet.
FastAPI also takes `bytes` for a file's content; here the content is `UploadFile::content`.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:test}}
```

`TestMultipart` builds the body: `.file(name, filename, content type, content)` adds a file, and `.text(name, value)` a text field.
