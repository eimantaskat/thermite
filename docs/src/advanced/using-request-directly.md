# Using the request directly

A handler reads what it declares through extractors, such as `Path`, `Header` or a [dependency](../tutorial/dependencies.md), and the docs list those.
For the rest of the request, it takes `RequestInfo`.

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:imports}}
```

## RequestInfo

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:request_info}}
```

`RequestInfo` holds what came with the request, except the body:

- `method()`, `uri()` with `path()` and `query()`, and `headers()`;
- `client()`, the client's address;
- `base_url()`, the scheme, the `Host` header and the [root path](behind-a-proxy.md#a-path-prefix), and `url()`, the whole URL;
- `scheme()` and `root_path()`, which a [proxy](behind-a-proxy.md) in front sets;
- `extension::<T>()`, a value the server or a middleware put there, as the next section shows;
- `url_for(...)` and `url_path_for(...)`, the URL of another route, as the section after that does.

The body is read by `Json`, `Form` and the others, which validate it, so a handler that needs it takes one of those.

`/items/foo` answers:

```json
{"item_id":"foo","method":"GET","path":"/items/foo","client_host":"127.0.0.1"}
```

`client()` is a `SocketAddr`, an IP address and a port, with `ip()` the host.
It is the address the connection came from, so behind a proxy it is the proxy's, unless the server [trusts the proxy](behind-a-proxy.md#the-clients-address-and-scheme) to name the client.
It is `Option`, since a request through a [Unix socket](server-settings.md#a-unix-socket) has none; a request over TCP or from the test client always has one.
The test client reports `127.0.0.1:50000`, since a `SocketAddr` holds an IP address.

## A value from the server or a middleware

The request's extensions are a map holding one value of each type, which the server and middleware fill in for handlers, and `Extension<T>` takes one out.
The server puts the request's ID there once it is told to give requests IDs:

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:main}}
```

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:request_id}}
```

`with_request_ids(RequestIds::new())` gives every request an ID, such as `5b2e9f3c-0d41-4e8a-9c07-1f6a3b8d2e45`, and the response carries it in the `x-request-id` header, so a client reporting a problem can quote it.
The request's logs, the access log included, are written inside a `request` span recording it as `request_id`, so a log line can be found from the ID, as [Server settings](server-settings.md#request-ids) shows.

The handler gets a clone of the value, which for a `RequestId` is as cheap as a counter going up, since it holds its text behind an `Arc`.
If nothing put one there, here a server without `with_request_ids`, it is a mistake in the app rather than in the request, so the route answers a 500 and the app logs which type was missing.
A handler that can do without it takes `Option<Extension<RequestId>>`, which is `None` instead.
`request.extension::<RequestId>()` reads the same value from a `RequestInfo`, as an `Option`.

A middleware hands a value of its own to handlers the same way, with `request.extensions_mut().insert(value)` before `next.run(request)`, as [`Extension`'s reference](../api/thermite/struct.Extension.html) shows, and a handler takes it as `Extension<T>`.

The app holds this page's routes, and the `main` above serves it:

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:app}}
```

## The URL of a route

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:url_for}}
```

`url_for("read_item", [("item_id", ...)])` gives the URL of the route named `read_item`, with its parameters filled in.
A route made by an attribute is named after its handler, and a WebSocket route too.
The parameters are pairs of a name and any value that `Display`s, such as a string or a number.
`/latest` answers:

```json
{"href":"https://testserver/items/new%20arrivals"}
```

The value is percent-encoded, so the space becomes `%20` and the URL is one any client takes.
`url_path_for` gives only the path, `/items/new%20arrivals`.

It fails with a `UrlForError` when no route has that name and exactly those parameters, or when a value is empty, `.`, `..` or holds a `/`, which would change the path's segments.
It also fails, with `UrlForError::Ambiguous`, when routes at different paths share the name and the parameters, as handlers of the same name in two modules do, such as `v1::read_items` and `v2::read_items`: the name can't tell which URL is meant, and naming one of them by hand settles it.
With `?`, the error answers a 500, since a wrong name is a mistake in the app.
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

`cargo run -p docs_src --bin using_request_directly` runs this page's app, with the `main` shown above.

## In the docs

`RequestInfo`, `Extension` and an extractor of your own add nothing to the docs, since the docs can't know what they read.
A value the docs should show, such as a header the client has to send, belongs in a `Header` model, which a [dependency](../tutorial/dependencies.md) can then read.
An extractor can also add to the route's description and responses through the trait's `describe` method, which the built-in extractors use.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/using_request_directly.rs:test}}
```

The test client gives IDs only when told, as the server does, so `with_request_ids` is set on it too.
