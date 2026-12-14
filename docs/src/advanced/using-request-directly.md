# Using the request directly

FastAPI's handlers can take the Starlette `Request` and read anything from it.
A Thermite handler reads what it declares through extractors, such as `Path`, `Header` or a [dependency](../tutorial/dependencies.md), and the docs list those.
For the rest of the request, it takes `RequestInfo`, the counterpart of `request: Request`.

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:imports}}
```

## RequestInfo

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:request_info}}
```

`RequestInfo` holds what came with the request, except the body:

- `method()`, `uri()` with `path()` and `query()`, and `headers()`;
- `client()`, the client's address, FastAPI's `request.client`;
- `base_url()`, the scheme, the `Host` header and the [root path](behind-a-proxy.md#a-path-prefix), FastAPI's `request.base_url`, and `url()`, the whole URL, FastAPI's `request.url`;
- `scheme()` and `root_path()`, which a [proxy](behind-a-proxy.md) in front sets;
- `extension::<T>()`, a value a middleware put there, as the next section does;
- `url_for(...)` and `url_path_for(...)`, the URL of another route, as the section after that does.

The body is read by `Json`, `Form` and the others, which validate it, so a handler that needs it takes one of those.

`/items/foo` answers:

```json
{"item_id":"foo","method":"GET","path":"/items/foo","client_host":"127.0.0.1"}
```

`client()` is a `SocketAddr`, an IP address and a port, with `ip()` the host FastAPI calls `client.host`.
It is the address the connection came from, so behind a proxy it is the proxy's, unless the server [trusts the proxy](behind-a-proxy.md#the-clients-address-and-scheme) to name the client.
It is `Option`, as FastAPI's is, though a request the server or the test client sends always has one.
The test client reports `127.0.0.1:50000`, where FastAPI's reports the host `testclient`: a `SocketAddr` holds an IP address, which `testclient` isn't.

## A value from a middleware

FastAPI's middleware hand values to handlers through `request.state`.
Here a middleware puts them in the request's extensions, a map holding one value of each type, and `Extension<T>` takes one out:

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:request_id}}
```

The handler gets a clone of the value, which `#[derive(Clone, Copy)]` makes cheap for a type as small as one number.
If no middleware put one there, it is a mistake in the app rather than in the request, so the route answers a 500 and the app logs which type was missing, as FastAPI answers 500 when `request.state` lacks the attribute.
A handler that can do without it takes `Option<Extension<RequestId>>`, which is `None` instead.
`request.extension::<RequestId>()` reads the same value from a `RequestInfo`, as an `Option`.

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:app}}
```

The middleware here is a closure, `move |mut request, next| ...`, which owns the counter, so each request gets the next number.
It returns `next.run(request)` itself, a future, instead of an `async` block, since it has nothing to do after the route answers.

`AtomicI64` is a number that many threads can change at once without a lock: `fetch_add(1, ...)` adds one and gives the value from before.
`Ordering::Relaxed` asks only that the addition itself is never lost, which is all a counter needs.
The closure is the counter's only owner and changes it only through `&`, so it needs no `Arc` or lock.
A middleware can't take [`State`](../tutorial/background-tasks.md#state-shared-by-every-request), so it holds what it needs itself.

## The URL of a route

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:url_for}}
```

`url_for("read_item", [("item_id", ...)])` is FastAPI's `request.url_for("read_item", item_id=...)`.
A route made by an attribute is named after its handler, as in FastAPI, and a WebSocket route too.
The parameters are pairs of a name and any value that `Display`s, such as a string or a number.
`/latest` answers:

```json
{"href":"https://testserver/items/new%20arrivals"}
```

The value is percent-encoded, so the space becomes `%20`; Starlette puts it in as it is, which makes a URL a client may refuse.
`url_path_for` gives only the path, `/items/new%20arrivals`, like Starlette's `app.url_path_for`.

It fails with a `UrlForError` when no route has that name and exactly those parameters, or when a value is empty, `.`, `..` or holds a `/`, which would change the path's segments.
It also fails, with `UrlForError::Ambiguous`, when routes at different paths share the name and the parameters, as handlers of the same name in two modules do, such as `v1::read_items` and `v2::read_items`: the name can't tell which URL is meant, and naming one of them by hand settles it.
With `?`, the error answers a 500, as Starlette's `NoMatchFound` does, since a wrong name is a mistake in the app.
The app builds the table of names when it starts, so it holds every route, whenever it was added.
Handing the table to a request has a cost, so the app hands it only to what can read it: the requests of a route that takes `RequestInfo`, directly or through a dependency, and the copy of the request an exception handler gets. A middleware doesn't get it.

### Naming a route by hand

A closure has no name, so a route made from one has no URL until it is given a name:

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:named}}
```

`.name("home")` names the route, and `/back` answers `/`.
A route attribute takes it as `#[get("/items/{item_id}", name = "item")]`, in place of the handler's name.
The name also gives the route its summary and operation id in the docs, as a handler's name does.

A name given by hand is meant to find one URL, so adding a second route at another path with the same name and the same parameters fails with `RouteError::DuplicateRouteName`, rather than leaving `url_for` to pick one.
Routes at the same path, such as a GET and a POST, may share a name, since they have the same URL.
A router included under two prefixes puts each of its routes at two paths, so a name given by hand to one of them is refused when the router is included the second time.
Name the route once per prefix instead, from a function that takes the name, or leave it unnamed when no URL is built for it, since its handler's name, shared by both paths, is ambiguous.
A static files mount can be named too, which [Static files](../tutorial/static-files.md#linking-to-a-file) shows.

## An extractor of your own

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:extractor}}
```

An extractor is a type that implements the `FromRequest` trait, as `RequestInfo` and `Extension` do.
`from_request` gets the `Request` and builds the value, or fails with its `Rejection`, which the client gets as the answer.
Reading a header can't fail here, so the rejection is `Infallible`, a type with no values, which tells the compiler the `Err` never happens.

`Request` is `http::Request<Bytes>`, the `http` crate's request with its body already read, so an extractor sees `request.body()` too, except for a multipart form, which the router reads as it arrives and hands over as the form's values and files, leaving `request.body()` empty.
The second argument, `&Arguments`, holds the path, query, header and cookie values the route declared, already validated; an extractor that reads only the request ignores it with `_`.
An extractor built on another one, such as one that makes a `RequestInfo` inside its `from_request`, also implements `require` and calls the other's, as `<RequestInfo as FromRequest>::require(requirements)`: that is how the app learns what its routes read.
Without it, `url_for` on that `RequestInfo` fails with `UrlForError::NoRouteTable`, whose message names the `require` to call, whatever the other routes read.

`cargo run -p docs_src --bin using_request_directly` runs this page's app, and `main` is the same as in [First steps](../tutorial/first-steps.md).

## In the docs

`RequestInfo`, `Extension` and an extractor of your own add nothing to the docs, since the docs can't know what they read, as FastAPI's `Request` adds nothing.
A value the docs should show, such as a header the client has to send, belongs in a `Header` model, which a [dependency](../tutorial/dependencies.md) can then read.
An extractor can also add to the route's description and responses through the trait's `describe` method, which the built-in extractors use.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:test}}
```
