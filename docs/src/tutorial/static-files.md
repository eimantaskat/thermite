# Static files

`StaticFiles` serves the files of a directory, as FastAPI's `StaticFiles` does.
It needs Thermite's `static-files` feature, which this page's app turns on; it builds no other crate, as [Cargo features](../advanced/features.md) explains:

```toml
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["static-files"] }
```

```rust
{{#include ../../../docs_src/src/bin/static_files.rs:imports}}

{{#include ../../../docs_src/src/bin/static_files.rs:app}}
```

`mount("/static", ...)` serves the directory `static` under `/static`, so `static/hello.txt` is at `/static/hello.txt`.
The directory is relative to where the program runs, so this page's app is run from the `docs_src` directory, which holds `static`:

```console
$ cd docs_src
$ cargo run --bin static_files
```

`/static/hello.txt` answers `Hello from a file`, with `Content-Type: text/plain; charset=utf-8` guessed from the extension.
A file that doesn't exist is the usual 404:

```json
{"detail":"Not Found"}
```

The answers carry `ETag` and `Last-Modified`, so a browser can ask whether its copy is still current and get a 304 without the file.
Range requests, which a video player or a resumed download sends, are answered with only the part asked for: `Range: bytes=0-4` answers 206 with `Hello`.

A directory that doesn't exist is an error from `mount`, so the server doesn't start without its files:

```text
the static files mounted at `/static` come from `no-such-directory`, which is not a directory
```

`.check_dir(false)` turns that check off, for a directory created after the app is built.

## Linking to a file

`.name("static")` names the mount, so a handler can build the URL of one of its files, as it can a route's on [Using the request directly](../advanced/using-request-directly.md#the-url-of-a-route):

```rust
{{#include ../../../docs_src/src/bin/static_files.rs:named}}
```

`/stylesheet` answers `/static/css/site.css`.
A mount takes one parameter, `path`, the file's path below the mount.
A file's path has one rule: it is relative, and each of its segments is one plain file name.
A leading `/`, an empty path, a segment that is empty, `.` or `..`, or one holding a NUL fails with a `UrlForError`, and so, on Windows, does a segment holding a backslash or a colon, such as `C:`, or ending in a dot or a space, which the mount refuses or reads as something else there.
A URL then names its file one way only, rather than through `./` or `//`, which the mount would also follow.
Each segment is percent-encoded, so `a b.txt` becomes `a%20b.txt`, and `url_for` puts the app's URL in front.
The file needn't exist: the URL is built from the name alone.

A mount's name is given by hand, so another mount or a route with a single parameter named `path` can't go by it: `mount` fails with `RouteError::DuplicateRouteName`.

## Hidden files

A path with a file or directory whose name starts with a dot answers 404, whatever is there, so a `.env` or a `.git` directory left in the served directory stays private.
`.well-known` at the top of the directory is served, for files such as `/.well-known/security.txt` when the mount is at `/`, though a name starting with a dot inside it is still hidden.
The name the file system finds counts too: a symbolic link or Windows junction to `.env` inside the directory answers 404, and so does `ENV~1`, the short name Windows may give `.env`.
With `.follow_symlink(true)`, a link to a file outside the directory answers 404 when a name on the target's real path starts with a dot, such as `/srv/app/.env` or a file under `/home/me/.config`, since a link is no reason to serve what the directory would hide.
Only the names below the deepest directory the target shares with the served directory count, so a directory under `/home/me/.local` can still link to a file beside it under `/home/me/.local`, and only the target's real path is checked, not the links on the way to it.
The file sent is the one opened at the real path that was checked, so a link changed in the meantime doesn't change what is sent, and on Unix a file put in place of the one checked answers 404.
A hard link can't be told apart from its file.
The check is on the name as written, so `.WELL-KNOWN` answers 404 even where the file system ignores case.
`.serve_hidden_files(true)` serves them all.

Every file is sent with `X-Content-Type-Options: nosniff`, and so is the 400 or 416 answering a range that can't be read or satisfied, so a browser keeps the `Content-Type` sent rather than guessing one from the bytes, which could run an uploaded text file as a script.

## Routes and mounts

Routes are tried before mounts, wherever the mount was added.
This differs from FastAPI, where routes and mounts are tried in the order they were added, so a mount at `/` has to come last.
It allows a mount at `/` with `.html(true)`, which serves a directory's `index.html` and a missing file's `404.html`, so a built front-end can sit behind the API routes:

```rust
{{#include ../../../docs_src/src/bin/static_files.rs:single_page}}
```

Here `/` still answers `Hello World` from the route, while `/hello.txt` and `/index.html` come from the directory.
A path that is neither is a 404, not `index.html`, so a single-page app whose own router handles paths such as `/settings` still needs a route answering those with `index.html`.
Behind [`SecurityHeadersMiddleware`](../advanced/middleware.md#the-middleware-thermite-provides), whose default `Content-Security-Policy` lets a page load nothing, such pages show without their scripts, styles and images; `.content_security_policy(Some(ContentSecurityPolicy::new("default-src 'self'")?))` lets them load their own files, and nothing from elsewhere.

A `Router` can mount files too, under its prefix.
Mounts don't appear in the docs, as in FastAPI.

## Behind a gateway

Files are often served by the gateway or a CDN in front of the app instead, which is faster at it.
Then the app needs no mount.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/static_files.rs:test}}
```

`cargo test` runs a crate's tests from the crate's directory, so `static` is found there.
