# Custom responses

Beside `Json<T>` and text, a handler can return HTML, plain text, a redirect or a file.
They are FastAPI's `HTMLResponse`, `PlainTextResponse`, `RedirectResponse` and `FileResponse`.

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:imports}}
```

## HTML

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:html}}
```

`Html(...)` sends its text with `Content-Type: text/html; charset=utf-8`.
In FastAPI, `response_class=HTMLResponse` on the route tells the docs the route sends HTML.
In Thermite the return type says it, so `/items/` is listed as:

```json
"200": {
  "description": "Successful Response",
  "content": {"text/html": {"schema": {"type": "string"}}}
}
```

`Html` takes a `&'static str`, a `String` or bytes, like `Body::from`.
It is returned data, so the route's `status` and [`ResponseParts`](response-parts.md) apply to it.

## Plain text

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:text}}
```

`PlainText(...)` sends `text/plain; charset=utf-8` and the docs list it as `text/plain`, as `response_class=PlainTextResponse` does.
A `String` or `&str` returned is sent and listed the same way; `PlainText` says so in the return type, and wraps any body, such as `Bytes`.

## Redirects

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:redirect}}
```

`Redirect::to(url)` answers `307 Temporary Redirect` with the URL in `Location` and an empty body, as `RedirectResponse(url)` does.
`with_status` picks another redirect, such as `303 See Other`, which tells the browser to follow a form's `POST` with a `GET`.

The URL is percent-encoded as Starlette encodes it: `/a path?x=é` becomes `/a%20path?x=%C3%A9`.
`%` is left alone, so a URL already encoded is sent as it is.

The docs list a redirect as the default 200, as FastAPI does for a `RedirectResponse` returned.

### Redirects to a page the request names

A login page often sends the user back to where they were, from a `?next=` in its URL.
`Redirect::to(next)` would send them wherever that link says, so a link to the real login page can lead to another site that looks like it.
`Redirect::try_to_local(next)` redirects only to a path on this site:

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:local_redirect}}
```

The target must start with a single `/`.
It returns a `NotLocal` error for a whole URL such as `https://example.com`, a scheme such as `javascript:`, a relative path, `//example.com` and `/\example.com`, which browsers read as another host, and a control character anywhere, such as the tab in `/\t/example.com`, which browsers drop.
The encoding alone would send `/\example.com` as `/%5Cexample.com` and a tab as `%09`, both on this site, but no page means such a target, so it is refused rather than guessed at.
The check runs on the value once it is decoded, so `?next=%2F%2Fexample.com` is refused too.
Here a refused target sends the user to `/`; answering 400 is the other choice.

## Files

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:file}}
```

`FileResponse::new(path)` sends a file from disk, read in chunks as it is sent, so a large file is never in memory whole.
Like `StaticFiles`, it sends `ETag`, `Last-Modified`, `Accept-Ranges` and `X-Content-Type-Options: nosniff`, the last also on a 400 or 416 refusing its `Range`, answers a `Range` request with the part asked for, and a `HEAD` request with the headers only.
As in Starlette, it never answers `304 Not Modified`: that is for `StaticFiles`.

The media type is guessed from the file name, `text/plain; charset=utf-8` for `hello.txt`, and `.media_type(...)` sets one instead.
`.filename("hello.txt")` asks the browser to save the file under that name:

```text
content-disposition: attachment; filename="hello.txt"
```

A name with a space or a letter outside ASCII is percent-encoded and sent as `filename*=utf-8''...`, and `.inline("hello.txt")` asks the browser to show the file instead of saving it.
A file answers 200 unless told otherwise: `.with_status(StatusCode::NOT_FOUND)` or a `(StatusCode::NOT_FOUND, file)` pair sends an error page as a 404.

The file is looked up when the response is sent, so a path that doesn't exist answers a 500, as the `RuntimeError` Starlette raises does.
A `FileError` is attached to it, which an [exception handler](exception-handlers.md) can turn into a 404 with `.exception_handler(|_: &FileError| StatusCode::NOT_FOUND)`.
A handler, a rejection from an extractor or a dependency, and an [exception handler](exception-handlers.md#an-error-page-from-a-file) can send a file, since each answers for the request the file is read for.
A `FileResponse` a middleware returns answers a 500 with an error naming the file: the request is kept for the route and the exception handlers, not for the middleware around them, so a middleware sends a page by building the `Response` itself.

The path is relative to where the program runs, so this page's app is run from the `docs_src` directory, which holds `static/hello.txt`:

```console
$ cd docs_src
$ cargo run --bin custom_response
```

## Testing it

```rust
{{#include ../../../docs_src/src/bin/custom_response.rs:test}}
```

The test client follows redirects, as FastAPI's does, so `.follow_redirects(false)` keeps the `307` to check where it points.
