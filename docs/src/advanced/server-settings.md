# Server settings

Thermite's server is part of the program, so its settings are written in `main`, on the [`Server`](../api/thermite/struct.Server.html) before it serves the app.

```rust
{{#include ../../../docs_src/src/bin/server_settings.rs:imports}}

{{#include ../../../docs_src/src/bin/server_settings.rs:app}}
```

## The settings

```rust
{{#include ../../../docs_src/src/bin/server_settings.rs:settings}}
```

| Setting | Default | What it does |
| --- | --- | --- |
| `with_connection_limit(connections)` | 10,000 | At the limit, the server accepts no more connections until one closes |
| `with_head_size_limit(bytes)` | 64 KiB | A request whose request line and headers are larger is answered with a 431 |
| `with_header_read_timeout(duration)` | 30 s | A connection that takes longer to send a request's headers is closed |
| `with_keep_alive_timeout(duration)` | 5 s | A keep-alive connection that waits longer for its next request is closed |
| `with_write_timeout(duration)` | 30 s | A connection whose client takes none of its response for longer is closed |
| `with_body_limit(bytes)` | 2 MiB | A request whose body is larger is answered with a 413 before the app sees it, unless its route sets [its own](../tutorial/request-files.md#size-limit) |
| `with_body_read_timeout(duration)` | 30 s | A request whose body takes longer to arrive is answered with a 408, unless its route sets [its own](../tutorial/request-files.md#size-limit) |
| `with_request_timeout(duration)` | 60 s | An app that takes longer to answer is stopped, and the client gets a 503 |
| `with_background_task_limit(responses)` | 16 | With this many responses' background tasks running on a connection, its next request waits before the app sees it |
| `with_background_task_timeout(duration)` | 5 min | A response's background tasks that run longer are dropped |
| `with_linger_timeout(duration)` | 2 s | How long a connection the server closes goes on reading what the client still sends |
| `with_linger_limit(bytes)` | 1 MiB | How much a connection the server closes reads and discards before closing at once |
| `with_shutdown_timeout(duration)` | 30 s | How long a shutdown waits for requests and background tasks to finish |
| `with_request_ids(ids)` | None | Gives every request an ID, echoed in a header and recorded in its logs, as [Request IDs](#request-ids) explains |

Each method takes the server and gives it back, so they chain, and a later call replaces an earlier one.
The connection, background task and linger limits and the timeouts but the shutdown's take `None` to turn them off; the other size limits always hold.
[Defaults and limits](defaults-and-limits.md) lists these with every other limit, and what a client gets past each.

### Connections

The connection limit counts a connection until it closes and the [background tasks](../tutorial/background-tasks.md) of its responses have run, and a WebSocket until it closes.
At the limit the server stops accepting: a new client waits in the system's queue of pending connections and is served once another connection closes, rather than being answered 503, so a client past the limit waits instead of being refused, while the server spends nothing on it beyond the system's queue.
A limit of 0 makes `serve` return `ServerError::LimitOutOfRange` before the app starts.

The header read timeout runs from when a connection opens until its first request's headers are in, and for each later request from its first byte.
The wait between requests on a keep-alive connection is the keep-alive timeout's, 5 seconds.
A gateway that keeps a pool of connections to the app needs a keep-alive timeout longer than its own idle timeout, or it may send a request on a connection as the app closes it, as [HTTPS](../deployment/https.md#idle-connections) explains.
Neither runs once a connection has become a WebSocket, which has [pings and an idle timeout](websockets.md#message-size-pings-and-idle-clients) of its own.

The write timeout counts how long a response waits for the client to take any of it, from a write its connection can't take until the client takes some.
A client that stops reading has its connection closed, the response cut short; the access log shows `complete=false` unless the whole response had already gone into the connection's buffers, which it can't tell from one the client read.
It counts the time without progress rather than the whole response, so a large download read at any pace isn't cut; a client that keeps taking a little at a time is bounded only by the connection limit.
A WebSocket isn't timed by it, since its pings drop a client that doesn't take a message.

Each timeout takes at most 365 days, and all but the shutdown's take more than zero, which would refuse every request; a timeout outside that makes `serve` return `ServerError::TimeoutOutOfRange` before the app starts, rather than be read as no timeout.

### Requests

The head size limit counts the request line and the headers together.
A request target over 65,534 bytes is answered with a 414, but at the default head size limit the head is too large first, and gets a 431; a limit above about 66 KiB lets the 414 through.
The limit takes at least 8 KiB, the smallest buffer hyper reads with, and a smaller one makes `serve` return `ServerError::LimitOutOfRange`.

The body limit counts the bytes as they arrive, so a client sending a larger body without a `Content-Length` is cut off as well.
The answer is `{"detail":"Content Too Large"}`, which the docs list for every route that reads a body.
This limit also bounds a file a client can [send](../tutorial/request-files.md), beside the app's own file size limit, 1 MiB unless `App::input_limits`, or `input_limits` on a route or router, sets it; a file past the memory its form may hold goes to disk, as [Large files](../tutorial/request-files.md#large-files) explains.
A `Content-Length` past the limit is answered with a 413 before any of the body is read, and the connection is [closed](#closing-a-connection) rather than the body read whole and dropped.

The body read timeout runs from when the headers are in until the whole body is, and a client that is slower gets `{"detail":"Request Timeout"}` with `connection: close`, before the app sees the request.
The request timeout starts after that, so a slow client gets a 408 and a slow app a 503, never one for the other.
A multipart form for a route with a form body is the exception: the router reads it as it arrives, after the middleware has run, so its 408, and the 413 or 400 of a body past its limit or malformed, come from inside the router and pass back through the middleware.
The request timeout starts once such a form has ended, or once the body read timeout has passed if nothing has read it by then, so a request is answered within the two timeouts together, 90 seconds by default.
A route taking [large files](../tutorial/request-files.md#size-limit) can set a longer body read timeout of its own, or a router one for all its routes, without the server waiting as long for every other body; the server learns the route from the path as the request arrives, before any middleware runs, so a middleware that rewrites the path doesn't change which timeout holds.
It ends once the app's response has its status and headers, so a [streamed body](stream-data.md), server-sent events and a WebSocket are not cut once they have started.
Past it, what the app was doing is dropped, as when a client goes away, and the client gets `{"detail":"Service Unavailable"}`.

### Closing a connection

A connection closed with part of a request still unread, such as the rest of a body answered with a 413 or a 408, would be reset, and a client still sending could lose the answer before reading it.
So when the server closes a connection, it first stops writing, then reads and discards what the client still sends, until the client closes its side, more than the linger limit has come, or the linger timeout has passed, and only then closes.
The client then reads the whole refusal instead of a reset.
A client that closes once it has its answer ends this at once; a WebSocket closes with a handshake of its own instead.
A connection lingering still counts against the connection limit, and a graceful shutdown waits for it only within the shutdown timeout.
A linger limit of 0 makes `serve` return `ServerError::LimitOutOfRange`, and a linger timeout of zero `ServerError::TimeoutOutOfRange`, before the app starts.

### Background tasks

A response's [background tasks](../tutorial/background-tasks.md) run once it is sent, beside the next requests on its connection.
The background task limit counts the responses on a connection whose tasks are still running: with 16 of them, the next request's head is read but its body isn't, nor is the app called, until one has ended.
A client sending requests faster than their tasks finish is slowed down rather than refused.
The limit holds per connection, so across the server it is at most 16 times the connection limit; a client opening many connections is bounded by the connection limit instead.
The wait isn't timed on its own, but it lasts at most as long as the background task timeout lets the tasks run.
A response without tasks takes no place.
A limit of 0 makes `serve` return `ServerError::LimitOutOfRange` before the app starts.

The background task timeout gives a response's tasks 5 minutes in all.
Past it the task running is dropped, as a request is past the request timeout, and those after it are skipped, with a warning in the log, as after a task that panics.
Work that takes longer belongs in a job queue rather than in a background task.

Under `TestClient`, each request is answered as if on a connection of its own and its response's tasks run before `send` returns, so the limit never makes a request wait; the timeout holds, set with `TestClient::with_background_task_timeout`.

## Stopping gracefully

```rust
{{#include ../../../docs_src/src/bin/server_settings.rs:main}}
```

`serve` runs until the process is killed.
`serve_with_shutdown(app, shutdown_requested)` also takes a function returning a future, and stops when that future ends, here on Ctrl+C.

A graceful shutdown stops accepting connections and closes WebSockets with 1012 (with the `websocket` feature), lets every request in progress finish and runs the background tasks that are left, and then stops the app's [resources](events.md).
What hasn't finished when the shutdown timeout passes is dropped.
The function is called a second time while shutting down, so a second Ctrl+C skips what is left of it.

The function is first called before the app's [resources](events.md) start, so a Ctrl+C while they start stops the server before it serves anything.
The startup is let finish, within the shutdown timeout, so the resources it started are stopped again; a second Ctrl+C, or the timeout passing, drops it instead, and resources that had started are then dropped without their stop running.
A startup that fails meanwhile still makes `serve_with_shutdown` return `ServerError::Startup`.

`tokio::signal::ctrl_c`, which needs tokio's `signal` feature, fails only when the program can't listen for the signal; it then waits forever with `pending()`, since ending would stop the server at once.
In a container, `docker stop` sends `SIGTERM` rather than Ctrl+C's `SIGINT`; `tokio::signal::unix::signal(SignalKind::terminate())` waits for it on Linux.

`cargo run -p docs_src --bin server_settings` runs this page's app, and Ctrl+C stops it.

## Other ways to start

- `Server::bind(address)` takes `"127.0.0.1:8000"`, `"0.0.0.0:8000"` to listen on every network interface, or a `SocketAddr`; port `0` picks a free port, which `server.local_address()` then gives.
- `Server::from_std(listener)` serves on a `std::net::TcpListener` made elsewhere.
- `Server::bind_unix(path)` listens on a Unix socket, for a gateway on the same machine, as the next section shows, `Server::bind_unix_with_permissions(path, mode)` gives the socket other permissions, and `Server::from_std_unix(listener)` serves on a `std::os::unix::net::UnixListener` made elsewhere. Both exist only on Unix systems such as Linux and macOS, not on Windows.

The server runs on the tokio runtime that `#[tokio::main]` starts, with one thread for each CPU core.
Every thread serves requests, so one process uses every core, with no worker processes to start, as [Threads and workers](../deployment/server-workers.md) explains.

## A Unix socket

A gateway on the same machine, such as nginx, can reach the app through a Unix socket, a file in place of a port:

```rust
{{#include ../../../docs_src/src/bin/unix_socket.rs:bind}}
```

- Nothing may be at the path yet. A file there, even a socket an earlier server left behind after a crash, makes `bind_unix` fail with `ServerError::Bind`, since a socket found there could be another server's that is still running, which removing it would leave running where no one can reach it. Remove a stale socket before starting, as a service manager can do before each start. A relative path is made absolute against the working directory as the socket is made.
- The server removes the file once it stops accepting on a graceful shutdown, and when it is dropped any other way, such as returning before serving with a setting out of range, or its task being aborted. It leaves the file alone if something else has taken its place since, and only a process that is killed leaves it behind. A listener from `from_std_unix` keeps its file, which belongs to what made it.
- Connecting needs write permission on the socket file itself. `bind_unix` gives it `0o600`, so only the app's own user can connect, rather than every user on the machine. A gateway running as another user needs `bind_unix_with_permissions(path, 0o660)` and a group it shares with the app: the socket's group is the app's, or the directory's when the directory has the setgid bit. A mode with bits outside `0o777` is refused with `ServerError::SocketPermissions` before anything is made. The permissions are set just after the socket is made, so keep it in a directory only the app's user and that group can enter, such as `/run/app` with mode `0750`, which also covers that moment.
- A request through the socket has no client address: `request.client()` is `None`, and the access log shows `client=unix`. The gateway's `X-Forwarded-For` and `X-Forwarded-Proto` are believed only after `TrustedProxies::with_unix_socket()`; `TrustedProxies::any()` covers every address but not the socket, so trusting every address doesn't make the server believe the headers of a local user who can reach the socket. Trust it only when nothing but the gateway can connect.
- A trust that no peer can match is refused when the server starts: trusted proxies without `with_unix_socket()` on a Unix socket make `serve` fail with `ServerError::UnixSocketNotTrusted`, and `with_unix_socket()` on a TCP address with `ServerError::UnixSocketTrustedOnTcp`. Addresses beside `with_unix_socket()` stay useful, since they tell which entries of `X-Forwarded-For` other trusted proxies wrote.
- With no `Host` header and no address of its own, the URLs the app builds name `localhost`, so the gateway has to pass `Host` on.
- `local_path()` gives the socket's path, and `local_address()` fails with `ServerError::LocalAddress`, since there is no address.

[HTTPS](../deployment/https.md#a-gateway-on-the-same-machine) shows the nginx side.

## The access log

The server logs one event for each request once it is done with: the client's address, the method, the path with its query, the HTTP version, the status, `duration_ms` and `complete`.
`duration_ms` runs from when the request was read until the response's last chunk was handed to the connection, in milliseconds to the microsecond; a streamed response is timed to its end, since its head says nothing about how long it ran.
`complete` is `true` once the whole response was handed to the connection, which doesn't mean the client received it: the last bytes may still be in the buffers between them.
It is `false` when the response was cut short, by a client that left, a stream that failed or a shutdown that ran out of time, and the status is then the one already sent.
A request cut off before its response was ready, by a client that left while its body was read or the handler ran, or a shutdown that ran out of time, is logged with `complete=false` and no `status` field; nothing is sent to a client that resets the connection before its body is in. A client that closes its side normally before its body is complete sent a malformed request, which is answered and logged 400.
It goes through the [`tracing`](https://crates.io/crates/tracing) crate, under the target `thermite::access`, and stays silent until the program installs a subscriber, such as `tracing_subscriber::fmt::init()` from the [`tracing-subscriber`](https://crates.io/crates/tracing-subscriber) crate.

## Request IDs

`Server::with_request_ids(RequestIds::new())` gives every request an ID, a version 4 UUID by default, so the logs of one request can be told from those of the others, and a client reporting a problem can quote the one its response carried:

- Handlers read it as an `Extension<RequestId>`, as [Using the request directly](using-request-directly.md#a-value-from-the-server-or-a-middleware) shows, and the request's `x-request-id` header holds it too.
- Every response carries it in `x-request-id`, those the server answers by itself included: a 413 or 408 for the body, the 503 of the request timeout and the 500 for a handler that panicked, which never pass through a middleware. A header of the same name the app put on a response is replaced, so the response always names the ID its logs carry. Only a request the HTTP parser refuses before the server reads it, such as one with a head past its limit, gets none.
- The app's work on the request, the reading of its response body, its background tasks and its WebSocket run inside a tracing span named `request`, under the target `thermite::request`, which records the ID as `request_id`, and the access log line is written inside the same span. With `tracing_subscriber::fmt` the line reads `INFO request{request_id=5b2e9f3c-...}: thermite::access: request client=...`, and so does every line the handler, its body, its tasks or its WebSocket log. A filter that turns `thermite::request` off drops the span, and the lines lose the ID.
- `.with_header(HeaderName::from_static("x-correlation-id"))?` reads and echoes another header. A header that already means something to a client, a proxy or the server is refused with `ServerError::RequestIdHeader`, since an ID written into it would change what they do: every header the `http` crate has a constant for, such as `content-type`, `authorization` or `host`, `forwarded`, `keep-alive`, `x-real-ip`, and any `x-forwarded-*`, `sec-*` or `proxy-*` header.

A request's own ID is replaced by default.
`.trust_incoming()` keeps the ID a request brings when it comes from one of the server's [trusted proxies](behind-a-proxy.md#the-clients-address-and-scheme), for an app behind a gateway that sets one, so the logs of both share it.
An ID from any other peer is replaced, since a client could otherwise choose the ID its requests are logged under, and pass for another request in the logs.
Trusting incoming IDs while the server trusts no proxy would keep none, so `serve` fails with `ServerError::IncomingRequestIdsUntrusted` before the app starts.
Even from a trusted proxy only an ID of 1 to 64 bytes, each an ASCII letter, digit, `-`, `_` or `.`, sent in one header, is kept; any other, an empty one or one sent twice included, is replaced by a new ID, and the replacement is logged inside the request's span at the `debug` level, without the value.
The request is still answered, since the ID only labels its logs: refusing it would turn a mislabelled request into a failed one, while replacing it keeps anything that could break a log line out of the logs.
`.with_max_incoming_length(bytes)?` changes the 64, from 1 to 256 bytes; any other length is refused with `ServerError::LimitOutOfRange` as it is set.

A new ID is a keyed hash of a counter, laid out as a version 4 UUID.
The key is drawn at random when the `RequestIds` is made and the counter never repeats, so IDs are unique with overwhelming probability, and the hash keeps the count of requests from showing.
They are not secret, and are not meant to be: an ID is no token and grants nothing.

`TestClient::with_request_ids` gives the test client's requests IDs the same way. Its requests come from `127.0.0.1:50000`, so `TestClient::with_trusted_proxies` naming `127.0.0.1` makes them come from a trusted proxy, and it has to be set before request IDs that trust incoming ones, or `with_request_ids` returns the same error.

## What is missing

- TLS is not supported: HTTPS is done by a gateway in front, which holds the certificate, as [Behind a proxy](behind-a-proxy.md) explains.
- HTTP/2 is not supported: the gateway speaks it with clients and HTTP/1.1 with the app.
- The server doesn't reload on changes; [`bacon`](https://crates.io/crates/bacon) rebuilds and restarts the app.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/server_settings.rs:test}}
```

`TestClient::with_body_limit` can test the limit alone, and `TestClient::with_request_timeout` the request timeout, but the other timeouts and the shutdown need a real server, here on port `0`, with [`reqwest`](https://crates.io/crates/reqwest) as a dev-dependency for the client.
`tokio::spawn` runs the server in the background, and `Notify`, from tokio's `sync` feature, is a signal one task sends another.

The test adds a middleware that tells it when a request reaches the app, so it asks the server to stop only once `/slow` is running, however slow the machine.
It still gets `done`, and `serving.await??` waits for the server to return.
The first `?` is for the task, which fails if it panicked, and the second for what `serve_with_shutdown` returned.
The body limit is set to 16 bytes, since a server refusing a large body closes the connection while the client may still be sending it, which the client reports as an error instead of the 413.
