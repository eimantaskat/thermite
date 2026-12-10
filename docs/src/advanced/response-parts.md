# Response headers, cookies and status

A handler usually returns its data and lets Thermite build the response.
To set a cookie, add a header or change the status as well, FastAPI gives the handler a `response: Response` parameter.
Thermite's is the `ResponseParts` extractor.

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:imports}}
```

## Cookies

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:cookies}}
```

`response.set_cookie(...)` is Starlette's `response.set_cookie(key, value, ...)`.
`SetCookie::new(name, value)` makes the cookie, and its methods set the attributes Starlette takes as keyword arguments.
Unlike Starlette's, a cookie is `Secure` and `HttpOnly` unless told otherwise: it travels only over HTTPS, and the page's JavaScript can't read it.
Chrome and Firefox treat `http://localhost` as secure, so local development there still gets the cookie, and so does [`TestClient`](../tutorial/testing.md), whose requests are https.
Safari doesn't keep a `Secure` cookie from `http://localhost`, and a phone or another machine reaching the app at a LAN address over plain HTTP gets none either; serve HTTPS locally there, or use `.secure(false)` in development only.
`.http_only(false)` is for a cookie the page reads itself, such as the theme here; `.secure(false)` sends it over plain HTTP too, where anyone on the network can read it.

| Starlette | Thermite |
| --- | --- |
| `max_age=3600` | `.max_age(Duration::from_secs(3600))` |
| `expires=datetime` | `.expires(SystemTime)` |
| `path="/admin"` | `.path("/admin")`, `/` unless set |
| `domain="example.com"` | `.domain("example.com")` |
| `secure=False`, `httponly=False` (Starlette's defaults) | `.secure(false)`, `.http_only(false)`, both `true` unless set |
| `samesite="strict"` | `.same_site(SameSite::Strict)`, `Lax` unless set |
| `partitioned=True` | `.partitioned()` |

Each cookie goes in its own `Set-Cookie` header, written as Starlette writes it, so `/cookie` answers:

```text
set-cookie: fakesession=fake-cookie-session-value; HttpOnly; Path=/; SameSite=lax; Secure
set-cookie: theme=dark; Max-Age=3600; Path=/; SameSite=lax; Secure
```

A value with characters other than letters, digits and ``!#$%&'*+-.^_`|~:`` is quoted, as Python's cookies quote it: `a b;c` becomes `"a b\073c"`.

`.expires_in(Duration::from_secs(3600))` sets `expires` an hour after each response that sends the cookie, worked out as the header is written, so a cookie built once stays good; `.expires(SystemTime)` names a fixed time instead, and the one set last applies.
`.without_path()` leaves `Path` out, so the browser sends the cookie back under the directory of the request that set it, such as `/account` for `/account/login`.
Only a response to a request in that same directory can then delete it, so a cookie that will be deleted is better given an explicit `.path(...)`.
Every cookie carries a `SameSite`: browsers given none disagree, some treating the cookie as `Lax` and others sending it with every request, so the attribute is always written.

`delete_cookie(&session_cookie(""))` sends the cookie it is given empty and already expired, which makes the browser drop it.
A browser drops a cookie only for one with the same name, path and domain, and from a page over plain HTTP only for one that isn't `Secure`, so `delete_cookie` takes the cookie built as it was set, its value aside.
A function that builds the cookie, `session_cookie` here, called both to set and to delete it, keeps the two alike.
`SetCookie::expire` turns any cookie into the one that deletes it.

`set_cookie` returns a `Result`, since some cookies can't be written: a name with a space, or one named after an attribute such as `expires`, as Python's cookies refuse them.
A cookie with `SameSite::None` or `.partitioned()` and `.secure(false)` is refused too, since browsers drop it, where Starlette writes it anyway.
So is a name with a prefix whose rules the cookie breaks, which browsers drop as well, the prefix matched in any case: `__Secure-` needs `Secure`, and `__Host-` needs `Secure`, `Path=/` and no domain, so a `__Host-` cookie is sent back to its own host only and no subdomain can set one over it.
So is a path that doesn't start with `/`, which browsers would ignore, an empty domain or one of dots alone, and an `expires` before 1970 or after 9999, which a cookie's date can't hold: each is a mistake to fix rather than one to write as something else.
`?` passes the error on, and `thermite::Error` takes any error, answering a 500 as an exception FastAPI doesn't handle would.

## Headers

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:headers}}
```

`insert_header` is FastAPI's `response.headers["X-Cat-Dog"] = ...`, and `append_header` adds a header beside one of the same name instead of replacing it.
The name is lowercased, so `/headers-and-object` answers with `x-cat-dog: alone in the world`.
The value may be a `&str`, a `String`, a number or a `HeaderValue`, and a name or value a header can't hold, such as one with a line break, is an `InvalidHeader` error.

## In a dependency

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:dependency}}
```

A dependency takes `ResponseParts` in its `Needs`, as a FastAPI dependency takes `response: Response`.
The handler and its dependencies all get the same parts for a request, so what any of them adds is on the response.

`ResponseParts` is a handle to something shared, like `BackgroundTasks`: an `Arc<Mutex<...>>` inside, so each clone points at the same headers.
That is why its methods take `&self`, not `&mut self`: the `Mutex` lets them change what it holds through a shared reference, a lock taken and released inside each call.

## Changing the status

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:status}}
```

`response.set_status(StatusCode::CREATED)` is FastAPI's `response.status_code = 201`.
The route answers 200, its `status`, for a task that exists, and 201 for one it just made.
`or_insert_with` runs its closure only when the key is missing, so the status changes only then.

As in FastAPI, the status set here changes returned data, such as a `Json`, a `String` or `Html`.
A response that brings its own status keeps it: a `Response` built by hand, a `Redirect`, or a `(StatusCode, T)` pair.

## When nothing is added

When the handler returns an `Err`, such as `Err(HttpError::new(...))` or `Err(StatusCode::UNAUTHORIZED)`, nothing set on `ResponseParts` is added, as FastAPI drops it when the handler raises `HTTPException`.
Neither is it when a dependency or an extractor refuses the request.

FastAPI also drops the headers when the handler returns a `Response` it built itself; Thermite still adds them, so a `Redirect` can carry the cookie a login sets.

`cargo run -p docs_src --bin response_parts` runs this page's app.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/response_parts.rs:test}}
```
