# Behind a proxy

In production an app usually sits behind a gateway or reverse proxy, such as nginx, Traefik, Kong or a cloud load balancer.
The gateway takes the HTTPS connection, routes requests by path and passes them on to the app over plain HTTP.
This page covers what that changes for the app.

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:imports}}
```

## A path prefix

A gateway often serves an app under a prefix that it strips: it gets `/api/v1/app` and sends `/app` to the app.
The routes are written without the prefix, as if the app were served at the root:

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:app}}
```

The app still has to know the prefix, since the links it hands out have to go through the gateway.
`Server::with_root_path` tells it; the prefix is the server's setting, since it describes how the server is reached, not what the app does:

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:main}}
```

With it, a request for `/app` answers:

```json
{"message":"Hello World","root_path":"/api/v1"}
```

`RequestInfo::root_path` gives the prefix to a handler.
A route never matches with the prefix in front: the gateway strips it, so the app sees each path once, in one form.
The prefix also goes in front of the URLs the app writes:

- `base_url` and `url_for` on [`RequestInfo`](using-request-directly.md) give `http://example.com/api/v1/...`.
- Swagger UI at `/docs`, reached as `/api/v1/docs`, loads its files from `/api/v1/docs/...` and the document from `/api/v1/openapi.json`, and so does ReDoc. Each root path's pages are built once, on its first request.
- The document lists `/api/v1` first among its `servers`, so "Try it out" sends its requests through the gateway.

The routes still match the path the gateway sends, so `/api/v1/app` sent straight to the app answers 404.
In nginx, `proxy_pass http://app:8000/;` with a `/` after the address strips the `location`'s prefix; in Traefik a `StripPrefix` middleware does, and Kong strips the matched path by default.

## The servers in the docs

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:servers}}
```

`App::server` adds an entry to the document's `servers`, and Swagger UI offers each in a menu above the routes; like the document, it needs the `openapi` feature.
Swagger UI's `Content-Security-Policy` lets "Try it out" reach each server's origin, here `https://stag.example.com` and `https://prod.example.com`, and no other.
A server whose host holds a `{variable}`, such as `https://{region}.example.com`, is valid OpenAPI and is listed, but its origin is only known once filled in, so it is left out of the policy and "Try it out" can't reach it.
Any other whole URL must be plain `http` or `https`: one with a user name, a percent-encoded host or a non-ASCII host, which has to be written in punycode, stops the app starting with `OpenApiError::UnreachableUrl`, naming the URL and why.
The root path is put first, unless one of the servers already has its URL; `App::without_root_path_in_servers()` leaves it out, as `root_path_in_servers=False` does.

## The client's address and scheme

The app sees the gateway as its client, so the gateway sends the original client's address and scheme in headers, `X-Forwarded-For` and `X-Forwarded-Proto`.
Anyone can send those headers, so the server believes them only from the gateways it is told to trust:

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:client}}
```

`with_trusted_proxies(TrustedProxies::new([...])?)` in `main` above takes addresses such as `127.0.0.1` and networks such as `10.0.0.0/8`, and `TrustedProxies::any()` trusts every peer, for a server only the gateway can reach.
A request from one of them gets its client and scheme from the headers:

- `X-Forwarded-For` lists every proxy a request went through, each appending the address it heard from, so the server walks it from the right and takes the first address that isn't a trusted proxy.
- `X-Forwarded-Proto` sets the scheme when it is `http`, `https`, `ws` or `wss`.

With `X-Forwarded-For: 203.0.113.7` and `X-Forwarded-Proto: https` from the gateway, `/client` answers:

```json
{"client":"203.0.113.7","scheme":"https","url":"https://example.com/api/v1/client"}
```

No proxy is trusted until listed, not even `127.0.0.1`, so an app reachable without the gateway can't be fooled by the headers.
A gateway reaching the app through a [Unix socket](server-settings.md#a-unix-socket) has no address to list, so `TrustedProxies::with_unix_socket()` trusts it, on Unix systems; `TrustedProxies::any()` doesn't, and serving on a socket with only addresses trusted fails when the server starts.

## HTTPS

The gateway holds the certificate and talks HTTPS with clients, and the app speaks plain HTTP to the gateway, which suits Thermite, since its server has no TLS.
With the gateway trusted, `X-Forwarded-Proto` makes `request.scheme()` `https`, so `url_for` writes `https://` links, and `HttpsRedirectMiddleware`, on [Advanced middleware](middleware.md#the-middleware-thermite-provides), lets the request through.
A [WebSocket](websockets.md#which-pages-may-connect) then accepts only `https` pages as its same origin.
The host comes from the `Host` header, which the gateway passes on as the client sent it, as the [HTTPS](../deployment/https.md) page's gateway setup does; the server reads no `X-Forwarded-Host`.
Often the gateway redirects plain requests and sends `Strict-Transport-Security` itself, as [HTTPS](../deployment/https.md#redirects-and-hsts) does with Caddy.

## The server behind a gateway

- `0.0.0.0` listens on every network interface, so a gateway in another container or machine can reach the app; `127.0.0.1` accepts only connections from the same machine.
- `with_keep_alive_timeout(None)` turns off the keep-alive timeout, which closes idle connections after 5 seconds, so the gateway's pool of connections to the app stays open as long as the gateway wants. Any client can then hold an idle connection open, so turn it off only for an app that nothing but the gateway reaches.
- The [body limit](server-settings.md) still applies, and the gateway's own limit, such as nginx's `client_max_body_size` of 1 MiB by default, has to be at least as large as the largest of them, a route's own [`body_limit`](../tutorial/request-files.md#size-limit) included.
- [CORS](../tutorial/cors.md) and [GZip](../tutorial/middleware.md#gzip) are often done by the gateway, and then stay off in the app.

`cargo run -p docs_src --bin behind_a_proxy` runs this page's app on port 8000 of every interface, under `/api/v1`.

## What is missing

The standard `Forwarded` header, and server variables in a `servers` entry, are not in Thermite yet.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/behind_a_proxy.rs:test}}
```

`TestClient::with_root_path` sends each request as if through a gateway that stripped the prefix.
The forwarded headers are read by the server, not the app, so the second test starts a server on a free port and sends a real request, as the gateway would.
`TestClient::with_trusted_proxies` believes them in process too, its requests coming from `127.0.0.1:50000`, which a test of the app alone can use instead.
