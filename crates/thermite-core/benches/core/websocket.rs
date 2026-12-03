use std::hint::black_box;
use std::net::SocketAddr;
use std::time::Instant;

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group};
use futures_util::{SinkExt, StreamExt};
use http::Method;
use thermite_core::{Arguments, Request, RouteDescription, Router, WebSocket};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite;

use crate::http_client::open_stream;
use crate::server::{MEBIBYTE, start};
use crate::support::runtime;

async fn echo_times(socket: WebSocket, times: usize) {
    let Ok(mut connection) = socket.accept().await else {
        return;
    };
    while let Ok(message) = connection.receive().await {
        for _ in 0..times {
            if connection.send(message.clone()).await.is_err() {
                return;
            }
        }
    }
}

async fn echo(_: Request, _: Arguments, socket: WebSocket) {
    echo_times(socket, 1).await;
}

// two writes before the next read, which Nagle's algorithm holds back until the first is acknowledged
async fn echo_twice(_: Request, _: Arguments, socket: WebSocket) {
    echo_times(socket, 2).await;
}

pub fn add_routes(router: &mut Router) {
    router
        .websocket(RouteDescription::new(Method::GET, "/ws"), echo)
        .expect("the WebSocket route");
    router
        .websocket(RouteDescription::new(Method::GET, "/ws/twice"), echo_twice)
        .expect("the twice echoing WebSocket route");
}

async fn connect_websocket(
    address: SocketAddr,
    path: &str,
) -> tokio_tungstenite::WebSocketStream<TcpStream> {
    let (socket, _) = tokio_tungstenite::client_async(
        format!("ws://{address}{path}"),
        open_stream(address).await,
    )
    .await
    .expect("an accepted handshake");
    socket
}

fn websocket(criterion: &mut Criterion) {
    let runtime = runtime();
    let address = start(&runtime);
    let mut group = criterion.benchmark_group("websocket");
    let small = tungstenite::Message::text("hello");
    let cases = [
        ("echo/small", "/ws", small.clone(), 1),
        (
            "echo/1_mib",
            "/ws",
            tungstenite::Message::binary(Bytes::from(vec![b'a'; MEBIBYTE])),
            1,
        ),
        ("echo_twice/small", "/ws/twice", small, 2),
    ];
    for (name, path, message, replies) in cases {
        group.throughput(Throughput::Bytes(message.len() as u64));
        group.bench_function(name, |bencher| {
            bencher.to_async(&runtime).iter_custom(|iterations| {
                let message = &message;
                async move {
                    let mut socket = connect_websocket(address, path).await;
                    let started = Instant::now();
                    for _ in 0..iterations {
                        socket.send(message.clone()).await.expect("a sent message");
                        for _ in 0..replies {
                            let echoed = socket.next().await.expect("an open socket");
                            black_box(echoed.expect("an echoed message"));
                        }
                    }
                    started.elapsed()
                }
            });
        });
    }
    group.finish();
}

criterion_group!(benches, websocket);
