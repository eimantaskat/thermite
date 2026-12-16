# Rate limiting

A rate limit caps how many requests each client sends, so one client can't take the whole server or try passwords as fast as it can.
`RateLimit` counts requests in memory and answers a client past its limit with `429 Too Many Requests`.
It needs the `rate-limit` feature:

```toml
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["rate-limit"] }
```

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:imports}}
```

## A limit for the whole app

`RateLimit::builder(count, period)` allows `count` requests per `period` for each client, and `build` checks the settings.
Added as a [middleware](middleware.md), it counts every request the app gets, 404s and WebSocket handshakes included:

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:app}}
```

A client that has sent nothing for a while may send a burst of requests at once, `count` of them unless `burst` says otherwise.
Once its burst is used, it earns one more request each `period / count`: here one every 0.6 seconds.
A smaller burst spreads a client's requests out; a larger one lets it send more at once than the period allows on average.

Past the limit, the request is answered without reaching the route:

```
HTTP/1.1 429 Too Many Requests
retry-after: 1
content-type: application/json

{"detail":"Too Many Requests"}
```

`Retry-After` is the number of whole seconds until the client's next request goes through, rounded up, at least 1.
The 429 of a route's or router's limit, below, is an `HttpError`, so an [exception handler](exception-handlers.md) for `HttpError` can answer it differently; that of a limit added as middleware is answered outside the exception handlers, as everything a middleware answers is.
A client is counted until it has earned its whole burst back, then dropped, so the limit holds only the clients that sent recently.

## Limits for routes and routers

A route or a router can have a limit of its own, such as a stricter one for logging in:

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:routes}}
```

- A route's limit is checked once a request has matched the route, before its parameters are read.
- A router's limit counts the requests of all its routes together: a client may send 10 reports an hour to `/admin`, not 10 to each route there.
- A route's own limit replaces its router's, and the innermost router's limit replaces those of the routers around it, as with a [body limit](defaults-and-limits.md#requests).
- A limit added as middleware counts every request first, so a route's limit can only make it stricter. Here a sixth login in a minute is answered 429, while `/admin/reports` still has its own count.
- One `RateLimit` is one count: given to several routes, or cloned, it counts their requests together. Two built on their own count on their own.

With the `openapi` feature, a route with its own or its router's limit lists the 429 among its responses in the document.
The limit added as middleware isn't listed, as no middleware's answers are.

## Who is a client

By default a client is the address a request came from, without its port, so one client opening several connections is still one client.
Behind a gateway every request comes from the gateway's address, so the gateway goes among the [trusted proxies](behind-a-proxy.md#the-clients-address-and-scheme): the address it names in `X-Forwarded-For` is then the client.
A client that isn't a trusted proxy can't pick its own address by sending `X-Forwarded-For`, which is ignored.
An IPv6 address counts by its `/64` network, which one client is usually given whole and could otherwise take a new address from for every request.

`key` counts requests by something else, such as an API key or a user:

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:key}}
```

The key function gets the request, its headers and [extensions](using-request-directly.md) included, so a middleware that finds the user can put them there for it.
A request the limit can't count isn't let through: when the key function returns `None`, the request is answered with 500 and the error is logged.
A key function that may find no key falls back to `RateLimitKey::client` itself, as this one does for a request without an API key.
The default key finds no address only for a request that came through a [Unix socket](server-settings.md#a-unix-socket) with no proxy trusted there, which is answered with 500 the same way.

## How many clients it counts

A limit counts at most 100,000 clients at once, set with `max_clients`.
A request from a new client while the limit counts as many as it may is answered with 503 and a `Retry-After` saying when room may free up at the earliest; the clients already counted are answered as before, and a warning is logged when the limit fills.
Finding the clients to drop goes through all of them, so when that frees less than a sixteenth of the limit, new clients are refused for `period / count`, at least 100 ms and at most a second, before it looks again; the time spent looking stays bounded however clients come and go.
A new client is never let through uncounted.
`max_clients(None)` turns the cap off, so the count grows with the clients sending at once.

## Limits a handler checks

Some limits count only what a handler decides counts: failed logins per account, failed password changes per session.
A `RateLimit` built as above, kept in the app's [state](../tutorial/background-tasks.md#state-shared-by-every-request) and given to no route, is counted by the handler under a key it chooses:

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:handler}}
```

- `charge(&key)` counts one request against the key, as a route's limit counts each request, and returns a `RateLimited` past the limit. A refused charge counts nothing.
- The `Charge` it returns is a receipt: `refund()` gives that request back to the limit that charged it. Here the login is charged before its password is verified and refunded once the password is right, so only failures stay counted. Dropping the receipt, as `?` does on an early return, keeps the request counted.
- `check(&key)` says whether one more request would be allowed now, counting nothing.

`?` turns a `RateLimited` into the `HttpError` a route's limit answers, 429 with `Retry-After`, so an [exception handler](exception-handlers.md) for `HttpError` shapes it the same way; one registered for `RateLimited` isn't called.
Its `retry_after()` is the wait itself, for an answer of the handler's own.

A charge is earned back over time, oldest first, as the key is let through again.
A refund gives back only what is left of its charge: nothing once the charge is earned back, and part of a request while it is partly earned back.
So a refund that comes late never gives back a charge made after it, and a key never gets back more than its whole burst.

Charging first means a login past the limit is answered 429 before its password is verified, even when the password is right, so an attacker learns nothing from it.
It also holds when one account's logins arrive at once: each takes its charge in turn, and the sixth is refused before its password is tried.
A handler that checks first and charges only on a failure leaves a gap: every login checked at the same time passes before any of them is charged, so an attacker sending many at once gets that many tries each time a failure is earned back.
`check` suits reading a limit without counting, such as showing how long an account stays locked.

Keying by the name a client sends has costs to weigh:

- Anyone can keep an account answering 429 by sending wrong passwords for it, which locks its owner out as well. Charging only for names that have an account would avoid that for the others, but the answers would then tell which accounts exist.
- Random names each take a place in the limit's count, so a client sending many can fill `max_clients`, after which new names get 503. The route's own limit here, 20 logins a minute per client, bounds what one client can do; `max_clients` is sized for a key anyone can make up, not for the number of accounts.
- A key made of the client's address and the name, such as `format!("{address} {name}")`, locks out only the client sending the wrong passwords, at the cost of letting an attacker with many addresses try more.

A key is made from text or bytes: an account name, a session ID, or a device's UUID as `RateLimitKey::from(device.as_bytes().as_slice())`.
The limit keeps only a 128-bit fingerprint of each key, hashed under a key random to the process, so it holds no account names; the handler makes names that are the same account into the same key, as `to_lowercase` does here.
One limit counts one thing: a state with a field for each, such as failed logins and failed password changes, keeps their counts apart.
Clones share one count, as they do on routes.

A key is counted from its first charge until it has earned its whole burst back; a check adds no key.
While the limit counts as many keys as `max_clients` allows, a new key gets `RateLimited::Full` from `check` as well as `charge`, which `?` answers with 503 and `Retry-After`.
It is a 503 rather than a 429 because the server has no room to count the key, not because the client went past its limit; and a check that let the new key through would let its password be tried uncounted.

A handler's limit isn't listed among the route's responses in the OpenAPI document, since the route doesn't know of it.

The limit measures time with tokio's clock, so a test that starts paused moves it on with `tokio::time::advance`, with the limit built inside the test (tokio's `test-util` feature):

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:handler_test}}
```

## What it doesn't do

- The server reads a request's body before the limit sees it, so a client past its limit still sends its body, within the route's [body limit and read timeout](defaults-and-limits.md#requests), which bound that work.
- Each process counts on its own. Several instances of an app behind one load balancer each let the full rate through, so the rate a client gets is the limit times the instances.
- [`TestClient`](../tutorial/testing.md) sends every request from `127.0.0.1`, so all its requests are one client, unless `TestClient::with_trusted_proxies` trusts that address and each request names its client in `X-Forwarded-For`.

The limit is checked in the middleware order: a middleware added after it runs first.
`CorsMiddleware` added after it, as above, puts its headers on the 429, so a browser lets the page read it; its answers to preflights then aren't counted.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/rate_limiting.rs:test}}
```

`cargo run -p docs_src --bin rate_limiting` runs the app with the route limits and the failed logins limit.
