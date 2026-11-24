# HTTPS

Thermite's server speaks plain HTTP, like uvicorn in most deployments.
HTTPS is done by a gateway in front of it, which holds the certificate, talks HTTPS and HTTP/2 with clients and passes the requests on over HTTP, as [Behind a proxy](../advanced/behind-a-proxy.md) explains.
The gateway might be a cloud load balancer, an ingress in Kubernetes, nginx, Traefik or Kong.

## The app behind Caddy

[Caddy](https://caddyserver.com) gets and renews certificates by itself, so a gateway takes a few lines.
The [complete app](../full-app.md) comes with a `compose.yaml` that runs it behind Caddy:

```yaml
{{#include ../../../examples/full-app/compose.yaml}}
```

And the `Caddyfile`, which answers HTTPS for a host and passes every request to the app:

```text
{{#include ../../../examples/full-app/Caddyfile}}
```

Then from the workspace root:

```console
docker compose -f examples/full-app/compose.yaml up --build
```

`https://localhost/docs` shows the app's docs, and `http://localhost` redirects to HTTPS.
Only Caddy publishes ports; the app is reachable only inside the network that Compose creates, under the name `app`.
For a real server, write its domain in place of `localhost`, point the domain's DNS at the server, and Caddy gets a certificate from Let's Encrypt when it starts.

## Idle connections

Caddy keeps a pool of connections to the app and reuses them for later requests, by default keeping an idle one for up to two minutes.
The app's [keep-alive timeout](../advanced/server-settings.md#connections) closes a connection that waits longer than that for its next request, and a gateway that sends a request just as the app closes the connection can answer the client with a 502.
The server's default is 5 seconds, as in uvicorn, so the complete app raises it to 30 with `KEEP_ALIVE_TIMEOUT_SECONDS`, and the `Caddyfile` sets `keepalive 25s`: Caddy closes an idle connection before the app would.
The app keeps a timeout, which still frees the connections of an idle client that reaches it some other way than through Caddy.

Another gateway needs the same: an idle timeout towards the app shorter than the app's keep-alive timeout, such as nginx's `keepalive_timeout` in an `upstream` block.
The complete app can also turn the timeout off with `KEEP_ALIVE_TIMEOUT_SECONDS=0`, for a gateway whose idle timeout cannot be set, as long as nothing but the gateway reaches it.

## What the app sees

Requests arrive from Caddy's address, over HTTP/1.1, with the client's address in `X-Forwarded-For` and the scheme in `X-Forwarded-Proto`, which the server reads once Caddy is among its trusted proxies, as [Behind a proxy](../advanced/behind-a-proxy.md#the-clients-address-and-scheme) shows.
