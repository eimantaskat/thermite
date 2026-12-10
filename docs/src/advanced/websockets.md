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
A handler returns `()`, `Result<(), WebSocketDisconnect>` or `Result<(), WebSocketException>`, which [Closing with a code](#closing-with-a-code) explains.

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
Thermite's `WebSocketException` is what a handler returns, not what a dependency fails with, so a dependency refuses with its rejection, as over HTTP.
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

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:app}}
```

The chat route takes `State<ChatLog>`, so the app adds one with `.state`, and the app wouldn't start without it.
`websocket_limits` is explained in the next section.
`cargo run -p docs_src --bin websockets` runs this page's app, and `main` is the same as in [First steps](../tutorial/first-steps.md).

## Sending to every client

FastAPI's chat example keeps a list of connections and sends each message to every one in turn.
Here each client of a room gets the room's lines through a `tokio::sync::broadcast` channel, which holds a fixed number of lines:

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:broadcast}}
```

`into_split` parts the connection into a `WebSocketSender` and a `WebSocketReceiver`, which can each be moved to a task of their own, as `tokio::spawn` needs.
The handler's own task receives what the client says and puts it in the room; the spawned task forwards what the room hears to the client.
The connection stays open until the handler has returned and both halves are dropped, or until it closes; once the receiver is dropped, a message from the client closes the connection with 1011, since nothing would take it, as does one it was dropped without taking.
The receiver must be read or dropped: while a message it hasn't taken waits, the server reads nothing more from the client, so it neither pings it nor sees it leave, until the unread timeout closes the connection.
A handler that returns a `WebSocketException` or panics closes the connection at once, whatever halves are still held, so the forwarding task here ends with it.

`sender.closed()` waits until the connection has closed, so the forwarding task ends as soon as the client leaves, rather than at the next line it would send.
`tokio::select!` waits for whichever comes first.

Sending to every client in turn, as FastAPI's example does, lets one slow client hold up the rest, for up to the ping timeout each.
The channel instead is one ring of the room's last 16 lines, shared by every client, not a buffer for each: a client that falls more than 16 lines behind reads `RecvError::Lagged`, which this example answers by closing it with 1013, "try again later", so the room holds 16 lines however slow its clients are.

A connection that isn't split can do the same from one task: `tokio::select!` over `connection.receive()` and `heard.recv()`, sending in the branch that got a line, since a `receive` that `select!` drops loses no message.

## Closing with a code

```rust
{{#include ../../../docs_src/src/bin/websockets.rs:notes}}
```

`accept_with` accepts with a `WebSocketAccept`, which is Starlette's `accept(subprotocol=..., headers=...)`: `with_subprotocol` picks the subprotocol, and `with_header` adds a header to the 101, here a cookie, which a browser keeps as for any other response.
`with_header` returns `Err(InvalidAcceptHeader::Header)` for a header the handshake or the server sets itself or that would break the connection: any `Sec-WebSocket-*`, `Connection`, `Upgrade`, `Content-Length`, `Transfer-Encoding`, `Keep-Alive`, `Proxy-Connection`, `TE`, `Trailer` and `Date`.
`with_subprotocol` returns `Err(InvalidAcceptHeader::Subprotocol)` for a value that isn't a single token, such as `chat, json`, and the subprotocol must be one of `requested_subprotocols()`: accepting with another is a mistake in the handler, logged and answered with 500.
`SetCookie::to_header_value` can fail too, so `welcome_back` gives `None` if either did, and the handler then answers 500 with `deny`; with these values neither does.

`iter_text` is Starlette's `iter_text()`: a stream of the client's text messages, which ends when the connection closes, so `while let` takes each in turn.
A binary message closes the connection with 1003 and ends the stream, as `receive_text` does; `iter_bytes` and `iter_json::<T>()` work the same way, and a message that isn't JSON of `T` closes it with 1007, as does one with an object that repeats a key, which an HTTP body is refused for too.
`next` comes from `futures_util::StreamExt`, which needs the futures-util crate.
The stream doesn't say how the connection ended; `receive` answers that once it has.
The stream borrows the receiver, so this handler splits the connection first, to send while it reads.

`WebSocketException` is Starlette's: a handler that returns one closes the connection with its code and reason, here 1008, "policy violation", for an empty note.
The reason is cut to the 123 bytes a close frame holds, as `close` cuts it.
A `WebSocketDisconnect` converts into one, so `?` passes on both.
Returned before accepting, it answers the handshake with a 403 without a body, as uvicorn does, and its reason is lost.
A handler that panics still closes with 1011.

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
Thermite checks the handshake's `Origin` header, which a browser always sends, and by default accepts only a page from the same origin: a page served from the host and port the `Host` header names.
When a [trusted proxy](behind-a-proxy.md#the-clients-address-and-scheme) says the client used `https`, the page has to be `https` too, so a plain `http` page on the same host, which anyone on the network could have altered, is refused.
Otherwise the page may be `http` or `https`, since the server can't tell whether a proxy it doesn't trust ended TLS in front of it.
Behind a gateway, the gateway passes the client's own `Host` on, as every URL the app writes also needs; one that replaces it with the app's address makes every browser's handshake a 403.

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
Each of them also takes the `Result` of `listed` or `with` as it is, as in `websocket_origins = WebSocketOrigins::listed(["https://app.example.com"])`, since an attribute has no place for `?`.
An origin that isn't one fails with `RouteError::InvalidWebSocketOrigin`: at once from `App::websocket_origins`, which returns a `Result`, and when the route is added or the router included otherwise; a later call doesn't replace the error.
Unlike the limits, they are taken whole: a route's own, else the innermost router's that sets them, else the app's.
An HTTP route given them is refused when the route, router or app is set up, with `RouteError::WebSocketOriginsOnHttpRoute`.

## How it differs from HTTP routes

- Middleware skips a handshake, as in FastAPI, where HTTP middleware skips WebSockets, unless it [runs on handshakes](middleware.md#websocket-handshakes), as `TrustedHostMiddleware` and `HttpsRedirectMiddleware` do.
- [Exception handlers](exception-handlers.md) see a handshake refused by a dependency or by `deny`, so the 403 above could be reshaped by one, but not the empty 403 of a failed validation or of a `WebSocketException` returned before accepting. No exception handler takes a `WebSocketException`, since after accepting there is no response to shape.
- WebSocket routes are left out of the docs, as FastAPI leaves them.
- When the server shuts down, it closes every WebSocket with 1012, "service restart", as uvicorn does.

## Compression

Thermite doesn't compress WebSocket messages: a browser asks for `permessage-deflate`, the server doesn't agree to it, and the two talk uncompressed.
Compression would hold a compressor and a decompressor per connection for as long as it is open, a few hundred KiB, more than the 64 KiB message this page's app allows.
A small compressed message can unpack to a very large one, and compressing a secret next to text an attacker chooses can reveal the secret through the compressed size.
A gateway in front of the app can compress instead, as [HTTPS](../deployment/https.md) sends TLS there.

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
