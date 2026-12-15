# Advanced middleware

The [tutorial's middleware](../tutorial/middleware.md) is an `async fn`.
A middleware with settings of its own is a type instead, which implements the `Middleware` trait.
This page writes one, a switch that answers 503 while the app is down for maintenance, and then shows the middleware Thermite provides.

```rust
{{#include ../../../docs_src/src/bin/custom_middleware.rs:imports}}
```

## The Middleware trait

```rust
{{#include ../../../docs_src/src/bin/custom_middleware.rs:middleware}}
```

A middleware is any type that implements the `Middleware` trait, whose one required method, `call`, takes the request and `next`, as the `async fn` did.
The difference is `&self`: `call` can read the middleware's own settings, here the paths that stay open and the `Retry-After` it sends.
An `async fn(Request, Next) -> Response` is a middleware because Thermite implements the trait for every function of that shape.

A trait names methods a type must have, and may give some of them a default body.
`impl Middleware for MaintenanceMiddleware` is where this type provides them, apart from the struct, and any type can implement any number of traits that way.
The compiler checks the implementation when the program is built, so passing `App::middleware` a type that doesn't implement the trait doesn't compile, rather than failing on the first request.

The middleware passes a request for an open path on, and answers any other at once, without calling `next`, so no route sees it.
`self.retry_after_seconds.into()` turns the number into a header value, since `HeaderValue` implements `From<u32>`.

`impl IntoIterator<Item = impl Into<String>>` lets `new` take an array of `&str`, a `Vec<String>` or anything else that gives strings one by one.

## Adding it

```rust
{{#include ../../../docs_src/src/bin/custom_middleware.rs:app}}
```

`App::middleware` takes the middleware by value and keeps it for every request, as it does an `async fn`.
A middleware is shared by all requests at once, from several threads, so the trait asks it to be `Send + Sync`, which a struct of `String`s and a number is.
State it has to change, such as a switch turned on and off while the app runs, goes behind a lock or an atomic, as the [state on Background tasks](../tutorial/background-tasks.md#state-shared-by-every-request) does.

`cargo run -p docs_src --bin custom_middleware` runs this page's app, and `main` is the same as in [First steps](../tutorial/first-steps.md).
`curl -i http://127.0.0.1:8000/` answers `503 Service Unavailable` with `Retry-After: 120`, and `curl http://127.0.0.1:8000/health` answers `ok`.

## WebSocket handshakes

A [WebSocket handshake](websockets.md#how-it-differs-from-http-routes) skips a middleware, so one written for HTTP requests, such as one that reads a body, never meets a handshake by surprise.
A middleware that has to check handshakes too, such as one that checks hosts or credentials, overrides the trait's second method, `fn runs_on_handshakes(&self) -> bool`, to return `true`; it returns `false` unless overridden, so a middleware that guards the app has to opt in, or its WebSocket routes stay open.
It then gets the handshake as a `GET` request; passing it on to `next` lets the WebSocket route accept it, and answering it by itself, with anything but the route's `101`, denies it.
A handshake is told apart the same way without the `websocket` feature, where no route accepts one, so a middleware sees the same requests in either build.

## The middleware Thermite provides

```rust
{{#include ../../../docs_src/src/bin/provided_middleware.rs:provided}}
```

These come with Thermite, beside [`CorsMiddleware`](../tutorial/cors.md), [`GZipMiddleware`](../tutorial/middleware.md#gzip) and, with the `rate-limit` feature, [`RateLimit`](rate-limiting.md):

- `TrustedHostMiddleware` answers a 400 `Invalid host header` in plain text to a request whose `Host` header is none of the allowed hosts, guarding against Host header attacks. `*.example.com` allows every subdomain, `*` any host, and a `*` anywhere else, a pattern that is not a bare host (`example.com:8000`, `https://example.com`), an empty pattern `""` or an empty list is refused when the middleware is built. A request for `example.com` is redirected to `www.example.com` when only that is allowed, unless `.www_redirect(false)`.
- `HttpsRedirectMiddleware` answers a request over `http` with a `307` to the same URL over `https`, and a handshake over `ws` with one to `wss`, dropping the port when it is 80 or 443. The redirect is built from the `Host` header, so it takes the same host patterns and answers any other host's plain request, or one with no `Host` header, with the same 400, so a request can't send the client to a host it names; `*` redirects any host that a `Host` header names. A request already over `https` passes whatever its host, so `TrustedHostMiddleware` with the same patterns checks those.
  `.hsts(Hsts::new(max_age))` makes what it lets through, every response over `https` and handshake over `wss`, carry `Strict-Transport-Security: max-age=...`, so a browser that has seen it goes straight to `https` for the host until the max-age runs out, without the first plain request a redirect needs; none is sent by default, and none on the redirects and 400s, which go over plain `http`, where a browser ignores it. A browser holds on to it for the whole max-age, so a short one, minutes, is a safe start while checking that every page works over `https`. The year above is for once that is checked. A max-age of `Duration::ZERO` tells browsers to forget it, and a fraction of a second is rounded up, so nothing else does. `.include_subdomains()` covers every subdomain too, and `.preload()` asks to be listed in browsers before a first visit, which [the preload list](https://hstspreload.org/) takes only with a max-age of at least a year and `includeSubDomains`, so `preload` refuses anything else. A response that already has the header keeps it.

Both run on WebSocket handshakes too.

`SecurityHeadersMiddleware` adds four headers that tell a browser to treat the app's responses more strictly:

- `X-Content-Type-Options: nosniff`, so a browser uses the `Content-Type` as given instead of guessing one.
- `X-Frame-Options: DENY`, so no page, the app's own included, can show the app's pages in a frame.
- `Referrer-Policy: no-referrer`, so a browser following a link out of the app doesn't tell the other site which URL it came from.
- `Content-Security-Policy: default-src 'none'; base-uri 'none'; form-action 'none'`, so a response a browser shows as a page loads nothing, no script, style, image or frame, can't move its links with `<base>` and can't send a form. An API answering JSON needs nothing more, and a response a browser is tricked into showing as a page can't run anything.

A header the response already has is kept, so a route that is meant to be framed can answer with its own `X-Frame-Options: SAMEORIGIN`, and the docs pages keep the policy they send. `.frame_options(Some(FrameOptions::SameOrigin))`, `.referrer_policy(Some(ReferrerPolicy::StrictOriginWhenCrossOrigin))` and `.content_security_policy(Some(ContentSecurityPolicy::new("default-src 'self'")?))` change a value for every route, and `None`, or `.content_type_options(false)`, sends none.
An app serving its own pages, such as [static files](../tutorial/static-files.md) in HTML mode, opens the policy as far as they need: `default-src 'self'` lets them load their own scripts, styles and images, and nothing from elsewhere.
`ContentSecurityPolicy::new` refuses a policy a browser would read differently from how it is written: one with a comma, which starts a second policy, a directive given twice, of which a browser keeps only the first, or a character a header can't hold.
The default policy has no `frame-ancestors`, which a browser would follow over `X-Frame-Options`, so framing is decided by `frame_options` alone.
It runs on what the middleware after it and the app answer, their 400s, 404s and 422s included, so it is added last to run first.
Answers the server gives by itself don't pass through it: a 413 for a body past its limit, a 408 or 503 when a timeout runs out, or the 500 for a handler that panicked. A multipart form the router reads as it arrives is refused from inside the router, so its 413, 408 or 400 does pass through.
It sends no `Strict-Transport-Security`, which `HttpsRedirectMiddleware::hsts` does, as that middleware knows which requests came over `https`.

The middleware added last runs first, so here the security headers wrap everything, and the host is checked before the redirect, which also lets `TrustedHostMiddleware` send a bare host to its `www.` form before `HttpsRedirectMiddleware` would refuse it: a request for `testserver` gets the 400, and one for `api.example.com:8000/?q=1` a redirect to `https://api.example.com:8000/?q=1`.
`cargo run -p docs_src --bin provided_middleware` runs this app.

Request IDs are given by the server rather than by a middleware, so the answers it gives by itself, which no middleware sees, carry them too, and every middleware sees the ID in the request's extensions; [Server settings](server-settings.md#request-ids) shows them.

Behind a gateway that ends TLS, the app sees plain HTTP, so `HttpsRedirectMiddleware` needs the gateway among the [trusted proxies](behind-a-proxy.md#the-clients-address-and-scheme) to know a request was `https`; often the gateway does the redirect itself.
[In production](../deployment/index.md#in-production) says which of them a deployed app adds.

## What a middleware can do

- Change the request before passing it on, through `request.headers_mut()` or `request.extensions_mut()`, as [Using the request directly](using-request-directly.md) does to hand a value to the routes.
- Answer by itself without calling `next`, as here.
- Change the response that `next.run` gives back, as the tutorial's does.
- Limit how long the rest takes: `next.run(request)` is a future like any other, so `tokio::time::timeout` can wrap it and answer a 504 when it runs out.

The body has been read whole when a middleware gets the request, so `request.body()` is the bytes the client sent; the [body limit](server-settings.md), the route's own or the server's, has already been applied.
A multipart form for a route with a form body is the exception: the router reads it as it arrives, after the middleware has run, so its files can go to disk; the middleware sees an empty body, unless it [reads the form whole](#reading-a-multipart-form), and the body limit and body read timeout are applied inside the router, whose 413, 408 or 400 the middleware sees on the way back, as [Large files](../tutorial/request-files.md#large-files) explains.
A response's body may be a [stream](stream-data.md), so a middleware that changes the body has to handle both, as `GZipMiddleware` does.

A middleware may also change the path, through `request.uri_mut()`, so the router picks another route.
The server chose the body limit by the path as the request arrived, before any middleware ran, and the router then holds the body to the limit of the route it picks too, its own or else the server's, so the smaller of the two applies: a rewrite can lower a body limit but never raise it.
A body past the route's limit answers the same 413, which the middleware sees on the way back.
A multipart form the server left to the router to read as it arrives, sent to a route that doesn't read one that way, is read whole first, so that route gets the body as sent and answers it by its own rules, such as 415 for a route that reads JSON.
The other input limits, such as the query parameter and form field counts, are always those of the route the router picks.

### Reading a multipart form

A middleware that needs the form itself, such as one checking a signature over the body or recording its size, reads it whole first with `read_whole_body`:

```rust
{{#include ../../../docs_src/src/bin/middleware_whole_form.rs:middleware}}
```

`read_whole_body(&mut request)` reads the body the router would have read as it arrives into `request.body()`, then the router reads the form from those bytes, its files going to disk past their memory limit as before.
The body is read within the same body limit and body read timeout, the route's or the server's, and a body past either is refused with `RequestBodyError`, whose `into_response()` is the 413, 408 or 400 the router would have answered.
That response is made in the middleware, outside the app's [exception handlers](exception-handlers.md#which-errors-reach-a-handler), so they don't reshape it; a middleware wanting another body builds one from `status()`.
For any other request, whose body is already whole, it does nothing, and without the `multipart` feature every body is whole, so the middleware works the same in either build.

The cost is memory: the whole form, files included, is held at once, up to the route's body limit, where a form read as it arrives holds at most 1 MiB of its files in memory, so a route taking 50 MiB uploads holds 50 MiB per request in flight.
A middleware therefore reads a form whole only for the requests that need it, as this one does by path, and leaves the rest to arrive as they are read.

```rust
{{#include ../../../docs_src/src/bin/middleware_whole_form.rs:test}}
```

## What is missing

A middleware sees the request, not the raw connection below it: it can't read a body as it arrives, or the messages of a WebSocket after the handshake.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/custom_middleware.rs:test}}
```

`TestClient` sends `Host: testserver` unless a request sets its own, so a test of an app with `TrustedHostMiddleware` sets the header, or allows `testserver` too.
