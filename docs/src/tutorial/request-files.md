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

An `UploadFile` gives the file's `filename()`, its `content_type()` if the client sent one, its `size()` in bytes, and its content, as [Large files](#large-files) shows.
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

Two limits bound an upload.
A file is at most 1 MiB, and a body at most 2 MiB, the server's body limit; past either the request is answered with a 413, a file with `{"detail":"File exceeded maximum size of 1024KB."}`.
A route that takes larger files raises both for itself: `input_limits` sets the file's limit, and `body_limit` the body's, with room beside the file for the form's other fields, and `body_read_timeout` gives the body longer to arrive:

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:limits}}
```

The server learns which route a request is for before it reads the body, so `body_limit` can be larger than the server's own, and every other route keeps the server's, 2 MiB by default.
A large limit lets any client that reaches the route send that much, and the body must arrive within the [body read timeout](../advanced/server-settings.md#requests), 30 seconds unless the server or the route sets another.
50 MiB in 30 seconds needs a client sending about 14 Mbit/s, so this route gives its body 10 minutes, while every other route keeps the server's 30 seconds and a client trickling a small body still gets its 408 soon.
A slower body is answered with a 408, and `None` turns the timeout off for the route, leaving the body bounded in size by the body limit but not in time: a client that stalls then holds its connection until the request ends or the server shuts down, and on a form read as it arrives the [request timeout](../advanced/server-settings.md) does not start either, since it waits for the form to end.
The route attribute checks it when the app is built: a timeout of zero or longer than 365 days fails with `RouteError::BodyReadTimeoutOutOfRange`.
`input_limits` changes only the limits it sets, here the file size: the route keeps every other limit the app sets with `App::input_limits`, and the default for the rest.
`Route::body_limit`, `Route::body_read_timeout` and `Route::input_limits` do the same for a route built without the attribute, and [`Router`](bigger-applications.md) has all three for every route in it, the innermost router's winning.
`App::input_limits` and `Server::with_body_limit` set them for every route at once.

`InputLimits` also bounds how many files and fields a form holds, 1,000 of each, and how large a text field is, 1 MiB; [Defaults and limits](../advanced/defaults-and-limits.md#forms-and-files) lists them all.

## Large files

A multipart form is read as it arrives, part by part, and each file is checked against its limit as its bytes come in, so one past it is refused before the rest of it is kept.
A form's files hold at most 1 MiB in memory, all of them together; a file that would go past it is written to a temporary file instead, as Starlette's `SpooledTemporaryFile` does.
Text fields are bounded as in an urlencoded form, by the field count and size limits, so the order a client sends the parts in doesn't change how the form is read.
The form is read whole before the handler runs, so by then every file is there, in memory or on disk.

`in_memory()` gives a file's bytes while they are in memory, and `None` once they are on disk.
`bytes().await` reads the whole file wherever it is, like FastAPI's `await file.read()`; for a large file, `reader()` reads it a piece at a time instead, keeping only one piece in memory:

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:read}}
```

The reader implements tokio's `AsyncRead` and `AsyncSeek`, so `read`, `read_exact`, `seek` and `tokio::io::copy`, which writes it elsewhere, all work on it, and tokio's `BufReader` around it reads it a line, or here a segment up to each newline, at a time; each reader starts at the file's beginning, with a position of its own.
`bytes()` and every read return an `io::Error` if the temporary file can't be read, which this handler answers with a 500.

The files of one request share one temporary file, in the system's temporary directory unless `App::upload_directory` names another.
It is created so that no other process can open it by name, its name isn't one a client chose, and it is deleted once the last of the request's files is dropped, even when the handler fails or the client goes away; a file a handler keeps, such as in a background task, keeps it until then.
A file has no path, so keeping it means copying it with `reader()`.

Three settings bound what the files may take:

- `InputLimits::with_file_memory_limit` sets how much of a form's files is held in memory, 1 MiB by default; a file past it sent to a route that takes none answers 413 `{"detail":"Files exceeded maximum size in memory of 1024KB."}`, and `None` keeps every file in memory
- `App::upload_disk_limit` bounds how many bytes of uploads all requests together keep on disk, 1 GiB by default; an upload past it, or one the disk is too full for, answers 503 `{"detail":"Service Unavailable"}`, since the server, not the request, is out of room, and `None` turns it off. A request's temporary file counts whole until the last of its files is dropped
- `App::upload_directory` must be writable: an app with a route that takes files creates a temporary file there as it starts, and fails to start if it can't

`InputLimits::with_part_header_size_limit` bounds the bytes read before a part's content, its boundary line and headers, or the preamble before the first part, 16 KiB by default, past which the form answers 413.

The form's body never reaches a [middleware](../advanced/middleware.md) whole: a multipart form for a route with a form body is handed to the router as it arrives, so the middleware sees `request.body()` empty, and the 413, 408 or 400 of a form past its limits comes back through it from the router.

FastAPI also takes `bytes` for a file's content; here it is `UploadFile::bytes`.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/request_files.rs:test}}
```

`TestMultipart` builds the body: `.file(name, filename, content type, content)` adds a file, and `.text(name, value)` a text field.
