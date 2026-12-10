use std::sync::Mutex;
use std::time::Duration;

use thermite::{WebSocket, websocket};

static OPEN: Mutex<u64> = Mutex::new(0);

#[websocket("/chat")]
async fn chat(socket: WebSocket) {
    let Ok(mut open) = OPEN.lock() else {
        return;
    };
    *open += 1;
    tokio::time::sleep(Duration::from_millis(1)).await;
    drop(socket);
}

fn main() {}
