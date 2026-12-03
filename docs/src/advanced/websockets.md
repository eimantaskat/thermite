# WebSockets

A WebSocket keeps a connection open so the client and the server can both send messages whenever they like, as in a chat.
This page follows FastAPI's WebSockets page.
WebSockets need Thermite's `websocket` feature, which builds the tokio-tungstenite crate, so this page's app turns it on; without it `WebSocket` and `#[websocket]` don't exist, as [Cargo features](features.md) explains:

```toml
thermite = { git = "https://github.com/eimantaskat/thermite", features = ["websocket"] }
```

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:imports}}
```

## A WebSocket route

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:echo}}
```

`#[websocket("/ws")]` is FastAPI's `@app.websocket("/ws")`.
The handler takes a `WebSocket` first, the connection before its handshake is answered, and `socket.accept().await` accepts it, giving a `WebSocketConnection` to talk on.

`receive_text` waits for the next text message, and `send_text` sends one; `receive_bytes`, `send_bytes`, `receive_json` and `send_json` work the same way for binary and JSON messages.
Each returns `Err(WebSocketDisconnect)` once the connection is closed, which `?` passes on, so this loop ends when the client leaves and the handler returns that error.
A handler returns either `()` or `Result<(), WebSocketDisconnect>`.

A browser connects with JavaScript:

```javascript
const socket = new WebSocket("ws://localhost:8000/ws");
socket.onmessage = (event) => console.log(event.data);
socket.onopen = () => socket.send("hello");
```

and logs `Message text was: hello`.

## Path, query, cookies and dependencies

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:dependency}}
```

After the `WebSocket`, a handler takes the same extractors as an HTTP route, read from the handshake request: `Path`, `Query`, `Header`, `Cookie`, `State` and [dependencies](../tutorial/dependencies.md).
A browser can't set headers on a WebSocket, which is why FastAPI's example reads a cookie or a `token` in the query instead.

When a dependency or an extractor of your own fails, the handshake is answered with its rejection and no connection is made: `/items/foo/ws` without a cookie or a token answers a 403 with `{"detail":"Not authenticated"}`.
FastAPI's example raises `WebSocketException(code=1008)` instead, which uvicorn answers with a 403 without a body.
A handler can also refuse by itself with `socket.deny(response)` in place of `accept`, for any `IntoResponse`, such as an `HttpError`.

A path, query, header or cookie value that fails validation answers a 403 with an empty body, as in FastAPI, where an HTTP route would answer 422.

With `?token=some-key-token&q=3`, sending `hi` gets three messages back:

```text
Session cookie or query token value is: some-key-token
Query parameter q is: 3
Message text was: hi, for item ID: foo
```

## Disconnects

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:disconnect}}
```

FastAPI catches `WebSocketDisconnect` with `except`.
Here it is the `Err` of `receive_text`, and `match` takes it apart: `loop` gives back the value its `break` carries, so `disconnect` is the error that ended the loop, with the close code the client sent and its reason.
Closing with 1001, "going away", the client leaves `Client #7 left the chat with the code 1001` in the log, which `GET /chat/log` lists.

`let Ok(mut connection) = ... else { return; }` takes the connection when `accept` succeeds and returns otherwise, since this handler returns `()` and can't pass the error on with `?`.

FastAPI's chat example sends each message to every connected client, which needs a connection split in two, one task receiving while another sends.
Thermite's connection can't be split yet, so that example has no counterpart here.

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:app}}
```

The chat route takes `State<ChatLog>`, so the app adds one with `.state`, and the app wouldn't start without it.
`websocket_limits` is explained in the next section.
`cargo run -p docs_src --bin websockets` runs this page's app, and `main` is the same as in [First steps](../tutorial/first-steps.md).

## Message size, pings and idle clients

Each WebSocket is held to four limits, which `WebSocketLimits` sets:

- **Message size**: a message or frame from the client larger than 1 MiB closes the connection with 1009, "message too big". What the server sends is not held to it.
- **Pings**: every 20 s the server pings the client, as uvicorn does. A client that doesn't answer within 20 s, or doesn't take a message the server sends within that time, is taken to be gone: the connection is dropped without a close frame, and the handler reads 1006.
- **Idle timeout**: a client that sends no message for 5 minutes is closed with 1001, "going away". Pings and their answers don't count, and neither does what the server sends.
- **Unread timeout**: a message from the client that the handler doesn't take within 5 minutes closes the connection with 1011, "internal error".

The server reads, pings and times the client on its own, whether or not the handler is waiting in `receive`.
It reads at most one message ahead of the handler; while that message waits for the handler, nothing more is read and the client isn't pinged or timed.
The unread timeout bounds that wait, so a handler that only sends can't be left holding a client that sent it one message and went away.
A handler that takes longer than that between two calls to `receive` raises it.

The app above lowers the message size to 64 KiB for every WebSocket route with `App::websocket_limits`.
A route that only sends, like this one, expects a quiet client, so it turns the idle timeout off:

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:limits}}
```

`websocket_limits = ...` on the attribute is `Route::websocket_limits`, and a `Router` takes `.websocket_limits(...)` for its WebSocket routes.
As with [input limits](defaults-and-limits.md#forms-and-files), each limit is the route's own if it sets one, then the innermost router's that does, then the app's, then the default, so this route keeps the app's 64 KiB.
`None` turns a timeout off, and a timeout of zero or over a year is refused when the route, router or app is set up, with `RouteError::WebSocketTimeoutOutOfRange`.

## Which pages may connect

A browser lets any page open a WebSocket to any server.
FastAPI, Starlette and uvicorn accept the handshake whatever page it comes from, so a page of another origin can talk to the app as the user.
It has the cookies the browser sends with its handshake: every cookie for a page on another subdomain of the same site, and the `SameSite=None` ones for a page on another site.
It also reaches what the user's browser can, such as an app on `localhost` or on an intranet.
Thermite checks the handshake's `Origin` header, which a browser always sends, and by default accepts only a page from the same origin: an `http` or `https` page served from the host and port the `Host` header names.
The scheme isn't compared, so a page served over `https` through a proxy that ends TLS still passes.

A handshake from another origin is refused with 403, as is `Origin: null`, which a sandboxed page or a local file sends.
One without `Origin` comes from a client that isn't a browser, such as a script or a mobile app, which no other site can drive, so it is let through.
An `Origin` that isn't an origin, or one sent twice, is refused with 400, as is a same-origin check without a valid `Host` header to compare with.

The same origin is judged by the `Host` header, which a page can choose: one that points a host name of its own at the app's address, which is called DNS rebinding, sends that name as both `Origin` and `Host`, and passes.
An app reached by its place on the network rather than by its name, such as one on `localhost`, adds [`TrustedHostMiddleware`](middleware.md) with its own host names; it runs on handshakes before the origin is checked, and answers 400 to any other host.

`WebSocketOrigins` says which pages may connect:

- `WebSocketOrigins::same_origin()`, the default.
- `WebSocketOrigins::listed(["https://app.example.com"])`, only the origins listed, compared with their scheme. The same origin isn't among them unless it is listed.
- `WebSocketOrigins::same_origin().with("https://app.example.com")`, the same origin and the one added.
- `WebSocketOrigins::any()`, every page, for a WebSocket that gives nothing a cookie or the user's place on the network would.

`listed` and `with` return `Err(InvalidOrigin)` for something that isn't an origin, such as `app.example.com` without a scheme or `https://app.example.com/` with a path, which no browser sends and so would never match.
A route that sends public prices to any page that asks:

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:origins}}
```

`websocket_origins = ...` on the attribute is `Route::websocket_origins`, a `Router` takes `.websocket_origins(...)` for its WebSocket routes, and `App::websocket_origins` sets them for every WebSocket route.
Unlike the limits, they are taken whole: a route's own, else the innermost router's that sets them, else the app's.
An HTTP route given them is refused when the route, router or app is set up, with `RouteError::WebSocketOriginsOnHttpRoute`.

## How it differs from HTTP routes

- Middleware skips a handshake, as in FastAPI, where HTTP middleware skips WebSockets, unless it [runs on handshakes](middleware.md#websocket-handshakes), as `TrustedHostMiddleware` and `HttpsRedirectMiddleware` do.
- [Exception handlers](exception-handlers.md) see a handshake refused by a dependency or by `deny`, so the 403 above could be reshaped by one, but not the empty 403 of a failed validation.
- WebSocket routes are left out of the docs, as FastAPI leaves them.
- When the server shuts down, it closes every WebSocket with 1012, "service restart", as uvicorn does.

## What is missing

Compression (`permessage-deflate`), extra headers on accept, `WebSocketException` and `iter_text()` are not in Thermite yet, nor is splitting a connection to send and receive from two tasks.

## Testing it

The test client opens WebSockets with both `test-client`, as on [Testing](../tutorial/testing.md), and `websocket` turned on.

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:test}}
```

`client.websocket(path).connect().await?` opens a WebSocket to the app, and the `TestWebSocket` it gives has the same `send_*` and `receive_*` methods as the handler's connection, plus `close(code, reason)`.
A refused handshake is `Err(TestWebSocketError::Denied(response))`, holding the response the app answered.
`.header(name, value)` before `connect` sends a header, such as a `Cookie`, or an `Origin` to connect as a page from another site would.
The test client sends no `Origin` of its own, so its handshakes pass whichever origins a route allows.
The test client answers the server's pings only while it is reading, so a test that leaves a `TestWebSocket` unread for longer than the ping interval and timeout together sees it dropped.
