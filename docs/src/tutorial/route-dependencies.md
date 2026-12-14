# Dependencies on routes, routers and the app

Some dependencies are there only for their checks, such as a token that must be valid, and the handler has no use for their value.
They can be listed on a route, a router or the app, which runs them without the handler asking for them.
A handler can still ask for one as an argument, [`_: Depends<T>`](dependencies.md#dependencies-that-guard-a-route), and both run the same way; listing them saves writing that argument on every handler.

## The dependencies

```rust
{{#include ../../../docs_src/src/bin/route_dependencies.rs:imports}}

{{#include ../../../docs_src/src/bin/route_dependencies.rs:dependencies}}
```

These are ordinary dependencies, as on [Dependencies](dependencies.md): each reads a header and refuses a wrong value with a 400.

## On a route

```rust
{{#include ../../../docs_src/src/bin/route_dependencies.rs:route}}
```

`dependencies(VerifiedToken, VerifiedKey)` in the route attribute runs both before the handler.
The attribute takes the types, since a Thermite dependency is a type rather than a function.

They run in the order listed, before the handler's arguments, and their values are dropped.
With both headers right, `/items` answers `[{"item":"Foo"},{"item":"Bar"}]`; with both wrong, the first to refuse answers:

```json
{"detail":"X-Token header invalid"}
```

What they read is checked with the route's parameters, so a request without the headers gets a 422 listing both:

```json
{"detail":[{"type":"missing","loc":["header","x-token"],"msg":"Field required","input":null},{"type":"missing","loc":["header","x-key"],"msg":"Field required","input":null}]}
```

The docs list `x-token` and `x-key` as the route's headers.

A handler added by method, without an attribute, takes them with `.dependency::<T>()`, beside `.status()`:

```rust
{{#include ../../../docs_src/src/bin/route_dependencies.rs:method}}
```

`::<T>` is the turbofish, which names a type parameter that nothing else would tell the compiler; here it is the dependency to run.
`cargo run -p docs_src --bin route_dependencies` runs this app, with both routes.

## On a router

`Router::dependency::<T>()` runs `T` for every route of the router, like `APIRouter(dependencies=[...])`.
[Bigger applications](bigger-applications.md#a-router-with-a-prefix-and-a-dependency) uses it to check a token on every route under `/items`.

It counts for every route of the router, whether added before or after it, and for the routers included in it.
To add dependencies to a router when including it, wrap it in a router that has them: `Router::new().dependency::<T>().include_router(router)`.

## On the app

The same two dependencies, this time for every route:

```rust
{{#include ../../../docs_src/src/bin/global_dependencies.rs:app}}
```

With `App::dependency::<T>()`, every route of the app runs it, those of included routers too.
The docs pages, static files and 404s don't, so `/docs` opens without a token.

The app checks and documents each route as it is added, so an app dependency must come before the routes.
Added after one, the app refuses to start rather than serve that route unguarded:

```text
the app dependency global_dependencies::VerifiedToken is added after GET /users, which doesn't run it; add app dependencies before the routes
```

`cargo run -p docs_src --bin global_dependencies` runs this app.

## In what order

A route runs the app's dependencies first, then each router's, the outermost first, then its own, and then the handler's arguments.
A dependency still runs once per request, so a handler that takes `Depends<VerifiedToken>` as well gets the value already made, unless it [resolves for each use](dependencies.md#a-dependency-resolved-for-each-use).
One with a [`close`](dependencies-with-cleanup.md) closes as it would when taken by the handler, and an [override](../advanced/testing-dependencies.md) replaces it here too.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/route_dependencies.rs:test}}
```

The app with its dependencies on every route is tested the same way:

```rust
{{#include ../../../docs_src/src/bin/global_dependencies.rs:test}}
```
