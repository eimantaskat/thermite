// a dependency is written the way users write one, as an async fn that may not await
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::error::Error;
use std::sync::{Mutex, PoisonError};

use futures_util::StreamExt;
use serde::Deserialize;
use thermite::http::header::SET_COOKIE;
use thermite::{
    App, CloseCode, Cookie, Dependency, Depends, HttpError, Json, Model, Path, Query, RouteError,
    Server, SetCookie, State, StatusCode, WebSocket, WebSocketAccept, WebSocketDisconnect,
    WebSocketException, WebSocketLimits, WebSocketOrigins, get, routes, websocket,
};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
// ANCHOR_END: imports

// ANCHOR: echo
#[websocket("/ws")]
async fn websocket_endpoint(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    loop {
        let data = connection.receive_text().await?;
        connection
            .send_text(format!("Message text was: {data}"))
            .await?;
    }
}
// ANCHOR_END: echo

// ANCHOR: dependency
#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session: Option<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Token {
    token: Option<String>,
}

#[derive(Clone)]
struct CookieOrToken(String);

impl Dependency for CookieOrToken {
    type Needs = (Cookie<Session>, Query<Token>);
    type Rejection = HttpError;

    async fn resolve((Cookie(cookie), Query(query)): Self::Needs) -> Result<Self, HttpError> {
        cookie
            .session
            .or(query.token)
            .map(Self)
            .ok_or_else(|| HttpError::new(StatusCode::FORBIDDEN, "Not authenticated"))
    }
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Paging {
    q: Option<i64>,
}

#[websocket("/items/{item_id}/ws")]
async fn item_websocket(
    socket: WebSocket,
    Path(ItemPath { item_id }): Path<ItemPath>,
    Query(Paging { q }): Query<Paging>,
    Depends(CookieOrToken(credentials)): Depends<CookieOrToken>,
) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    loop {
        let data = connection.receive_text().await?;
        connection
            .send_text(format!(
                "Session cookie or query token value is: {credentials}"
            ))
            .await?;
        if let Some(q) = q {
            connection
                .send_text(format!("Query parameter q is: {q}"))
                .await?;
        }
        connection
            .send_text(format!("Message text was: {data}, for item ID: {item_id}"))
            .await?;
    }
}
// ANCHOR_END: dependency

// ANCHOR: disconnect
#[derive(Default)]
struct ChatLog(Mutex<Vec<String>>);

impl ChatLog {
    fn add(&self, line: String) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line);
    }

    fn lines(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[get("/chat/log")]
async fn chat_log(State(log): State<ChatLog>) -> Json<Vec<String>> {
    Json(log.lines())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Client {
    client_id: i64,
}

#[websocket("/chat/{client_id}")]
async fn chat(
    socket: WebSocket,
    Path(Client { client_id }): Path<Client>,
    State(log): State<ChatLog>,
) {
    let Ok(mut connection) = socket.accept().await else {
        return;
    };
    let disconnect = loop {
        let text = match connection.receive_text().await {
            Ok(text) => text,
            Err(disconnect) => break disconnect,
        };
        log.add(format!("Client #{client_id} says: {text}"));
        if let Err(disconnect) = connection.send_text(format!("You wrote: {text}")).await {
            break disconnect;
        }
    };
    log.add(format!(
        "Client #{client_id} left the chat with the code {}",
        disconnect.code().as_u16()
    ));
}
// ANCHOR_END: disconnect

// ANCHOR: broadcast
struct ChatRoom(broadcast::Sender<String>);

impl Default for ChatRoom {
    fn default() -> Self {
        // the lines a client may fall behind by before it is closed
        Self(broadcast::channel(16).0)
    }
}

#[websocket("/room/{client_id}")]
async fn room(
    socket: WebSocket,
    Path(Client { client_id }): Path<Client>,
    State(room): State<ChatRoom>,
) -> Result<(), WebSocketDisconnect> {
    let mut heard = room.0.subscribe();
    let (mut sender, mut receiver) = socket.accept().await?.into_split();
    let forwarding = tokio::spawn(async move {
        loop {
            let line = tokio::select! {
                line = heard.recv() => line,
                _ = sender.closed() => return,
            };
            match line {
                Ok(line) => {
                    if sender.send_text(line).await.is_err() {
                        return;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    sender
                        .close(CloseCode::TRY_AGAIN_LATER, "too far behind")
                        .await;
                    return;
                }
                Err(RecvError::Closed) => return,
            }
        }
    });
    while let Ok(text) = receiver.receive_text().await {
        let _ = room.0.send(format!("Client #{client_id} says: {text}"));
    }
    let _ = room.0.send(format!("Client #{client_id} left the chat"));
    let _ = forwarding.await;
    Ok(())
}
// ANCHOR_END: broadcast

// ANCHOR: notes
fn welcome_back() -> Option<WebSocketAccept> {
    let cookie = SetCookie::new("visited", "yes").to_header_value().ok()?;
    WebSocketAccept::new().with_header(SET_COOKIE, cookie).ok()
}

#[websocket("/notes")]
async fn notes(socket: WebSocket) -> Result<(), WebSocketException> {
    let Some(accept) = welcome_back() else {
        socket.deny(StatusCode::INTERNAL_SERVER_ERROR);
        return Ok(());
    };
    let (mut sender, mut receiver) = socket.accept_with(accept).await?.into_split();
    let mut notes = receiver.iter_text();
    let mut count = 0;
    while let Some(note) = notes.next().await {
        if note.trim().is_empty() {
            return Err(
                WebSocketException::new(CloseCode::POLICY_VIOLATION).with_reason("empty note")
            );
        }
        count += 1;
        sender.send_text(format!("Note {count} saved")).await?;
    }
    Ok(())
}
// ANCHOR_END: notes

// ANCHOR: limits
#[websocket("/ticks", websocket_limits = WebSocketLimits::default().with_idle_timeout(None))]
async fn ticks(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    for tick in 1..=3 {
        connection.send_text(format!("tick {tick}")).await?;
    }
    Ok(())
}
// ANCHOR_END: limits

// ANCHOR: origins
#[websocket("/prices", websocket_origins = WebSocketOrigins::any())]
async fn prices(socket: WebSocket) -> Result<(), WebSocketDisconnect> {
    let mut connection = socket.accept().await?;
    connection.send_text("THRM 42.00").await?;
    Ok(())
}
// ANCHOR_END: origins

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new()
        .state(ChatLog::default())
        .state(ChatRoom::default())
        .websocket_limits(WebSocketLimits::default().with_message_size_limit(64 * 1024))?
        .routes(routes![
            websocket_endpoint,
            item_websocket,
            chat,
            chat_log,
            room,
            notes,
            ticks,
            prices
        ])
}
// ANCHOR_END: app

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{CloseCode, TestClient, TestWebSocketError};

    use super::*;

    #[tokio::test]
    async fn echoes_each_message() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/ws").connect().await?;

        socket.send_text("hello").await?;
        let answer = socket.receive_text().await?;
        socket.close(CloseCode::NORMAL, "").await;

        assert_eq!(answer, "Message text was: hello");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn refuses_a_handshake_without_a_cookie_or_a_token() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let connected = client.websocket("/items/foo/ws").connect().await;

        let Err(TestWebSocketError::Denied(response)) = connected else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.text()?, r#"{"detail":"Not authenticated"}"#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

#[cfg(test)]
mod limits_tests {
    use thermite::TestClient;

    use super::*;

    #[tokio::test]
    async fn sends_three_ticks() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/ticks").connect().await?;

        let mut ticks = Vec::new();
        for _ in 0..3 {
            ticks.push(socket.receive_text().await?);
        }

        assert_eq!(ticks, ["tick 1", "tick 2", "tick 3"]);
        client.stop().await;
        Ok(())
    }
}

#[cfg(test)]
mod origins_tests {
    use thermite::{TestClient, TestWebSocketError};

    use super::*;

    #[tokio::test]
    async fn refuses_a_page_from_another_site_but_on_the_prices() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let echo = client
            .websocket("/ws")
            .header("origin", "https://elsewhere.example.com")
            .connect()
            .await;
        let mut prices = client
            .websocket("/prices")
            .header("origin", "https://elsewhere.example.com")
            .connect()
            .await?;
        let same_site = client
            .websocket("/ws")
            .header("origin", "https://testserver")
            .connect()
            .await;

        let Err(TestWebSocketError::Denied(refused)) = echo else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(prices.receive_text().await?, "THRM 42.00");
        assert!(same_site.is_ok());
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn reads_a_message_of_64_kib() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/ws").connect().await?;
        let largest = "a".repeat(64 * 1024);

        socket.send_text(largest.clone()).await?;

        assert_eq!(
            socket.receive_text().await?,
            format!("Message text was: {largest}")
        );
        client.stop().await;
        Ok(())
    }
}

// the page shows these messages as they are
#[cfg(test)]
mod shown_tests {
    use std::time::Duration;

    use thermite::{CloseCode, TestClient, TestWebSocketError};

    use super::*;

    #[tokio::test]
    async fn reads_the_path_query_and_dependency_from_the_handshake() -> Result<(), Box<dyn Error>>
    {
        let client = TestClient::start(app()?).await?;
        let mut socket = client
            .websocket("/items/foo/ws?token=some-key-token&q=3")
            .connect()
            .await?;

        socket.send_text("hi").await?;
        let mut answers = Vec::new();
        for _ in 0..3 {
            answers.push(socket.receive_text().await?);
        }
        socket.close(CloseCode::NORMAL, "").await;

        assert_eq!(
            answers,
            [
                "Session cookie or query token value is: some-key-token",
                "Query parameter q is: 3",
                "Message text was: hi, for item ID: foo"
            ]
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn refuses_an_invalid_query_with_an_empty_403() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let connected = client
            .websocket("/items/foo/ws?token=some-key-token&q=three")
            .connect()
            .await;

        let Err(TestWebSocketError::Denied(response)) = connected else {
            return Err("the handshake was accepted".into());
        };
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.body().is_empty());
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn notes_when_a_client_leaves() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/chat/7").connect().await?;

        socket.send_text("hello").await?;
        let answer = socket.receive_text().await?;
        socket.close(CloseCode::GOING_AWAY, "bye").await;
        // the handler notes the close after answering it, so the log may lag behind by a moment
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..100 {
            lines = client.get("/chat/log").send().await?.json()?;
            if lines.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(answer, "You wrote: hello");
        assert_eq!(
            lines,
            [
                "Client #7 says: hello",
                "Client #7 left the chat with the code 1001"
            ]
        );
        client.stop().await;
        Ok(())
    }
}

#[cfg(test)]
mod broadcast_tests {
    use thermite::{CloseCode, TestClient};

    use super::*;

    #[tokio::test]
    async fn sends_each_line_to_every_client_in_the_room() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut alice = client.websocket("/room/1").connect().await?;
        let mut bob = client.websocket("/room/2").connect().await?;

        alice.send_text("hello").await?;
        let alice_heard = alice.receive_text().await?;
        let bob_heard = bob.receive_text().await?;
        bob.close(CloseCode::GOING_AWAY, "").await;
        let alice_heard_bob_leave = alice.receive_text().await?;

        assert_eq!(alice_heard, "Client #1 says: hello");
        assert_eq!(bob_heard, "Client #1 says: hello");
        assert_eq!(alice_heard_bob_leave, "Client #2 left the chat");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_client_that_sends_bytes_is_closed_and_leaves_the_room() -> Result<(), Box<dyn Error>>
    {
        let client = TestClient::start(app()?).await?;
        let mut alice = client.websocket("/room/1").connect().await?;
        let mut bob = client.websocket("/room/2").connect().await?;

        bob.send_bytes(vec![1]).await?;
        let closed = bob.receive_text().await.err().ok_or("still open")?;
        let alice_heard = alice.receive_text().await?;

        assert_eq!(closed.code(), CloseCode::UNSUPPORTED_DATA);
        assert_eq!(alice_heard, "Client #2 left the chat");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn closes_a_client_that_falls_behind_with_1013() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut alice = client.websocket("/room/1").connect().await?;
        let mut bob = client.websocket("/room/2").connect().await?;
        let line = "a".repeat(8 * 1024);

        // bob reads nothing meanwhile, so the lines pile up for him past the room's 16
        for _ in 0..64 {
            alice.send_text(line.clone()).await?;
            alice.receive_text().await?;
        }
        let closed = loop {
            if let Err(closed) = bob.receive_text().await {
                break closed;
            }
        };

        assert_eq!(closed.code(), CloseCode::TRY_AGAIN_LATER);
        assert_eq!(closed.reason(), "too far behind");
        client.stop().await;
        Ok(())
    }
}

#[cfg(test)]
mod notes_tests {
    use thermite::{CloseCode, TestClient};

    use super::*;

    #[tokio::test]
    async fn saves_notes_until_an_empty_one() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/notes").connect().await?;

        socket.send_text("buy milk").await?;
        let saved = socket.receive_text().await?;
        socket.send_text("  ").await?;
        let closed = socket.receive_text().await.err().ok_or("still open")?;

        assert_eq!(
            socket.headers()[SET_COOKIE],
            "visited=yes; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert_eq!(saved, "Note 1 saved");
        assert_eq!(
            (closed.code(), closed.reason()),
            (CloseCode::POLICY_VIOLATION, "empty note")
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn ends_when_the_client_leaves() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let mut socket = client.websocket("/notes").connect().await?;

        socket.send_text("buy milk").await?;
        socket.receive_text().await?;
        let closed = socket.close(CloseCode::NORMAL, "").await;

        assert_eq!(closed.code(), CloseCode::NORMAL);
        client.stop().await;
        Ok(())
    }
}
