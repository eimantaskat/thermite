use std::hint::black_box;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group};
use http::{Method, StatusCode};
use thermite_core::{Arguments, Request, Response, RouteDescription, Router, Server};
#[cfg(feature = "multipart")]
use thermite_core::{Field, InputLimits, Schema};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;

#[cfg(feature = "multipart")]
use crate::http_client::exchange;
use crate::http_client::{connect, handshake, open_stream, send};
use crate::support::{answer_ok, runtime};
#[cfg(feature = "multipart")]
use http_body_util::Full;
#[cfg(feature = "multipart")]
use hyper::client::conn::http1::SendRequest;

pub const MEBIBYTE: usize = 1024 * 1024;
// over the 2 MiB default, and declared only, since the server answers before reading it
const TOO_LARGE: usize = 3 * MEBIBYTE;
#[cfg(feature = "multipart")]
const FORM_BOUNDARY: &str = "bench-boundary";

async fn answer_body_length(request: Request, _: Arguments) -> Response {
    Response::new(request.body().len().to_string().into())
}

pub fn app() -> Router {
    let mut router = Router::new();
    router
        .route(RouteDescription::new(Method::GET, "/"), answer_ok)
        .expect("the root route");
    router
        .route(
            RouteDescription::new(Method::POST, "/upload"),
            answer_body_length,
        )
        .expect("the upload route");
    #[cfg(feature = "multipart")]
    router
        .route(
            RouteDescription::new(Method::POST, "/form")
                .form_body(Schema::object([Field::new("file", Schema::file())]))
                .with_body_limit(17 * MEBIBYTE)
                .with_input_limits(InputLimits::default().with_file_size_limit(16 * MEBIBYTE)),
            answer_ok,
        )
        .expect("the form route");
    #[cfg(feature = "websocket")]
    crate::websocket::add_routes(&mut router);
    router
}

// the server runs on the benchmark's runtime, which only polls it while a benchmark awaits
pub fn start(runtime: &Runtime) -> SocketAddr {
    runtime.block_on(async {
        let server = Server::bind("127.0.0.1:0").await.expect("a free port");
        let address = server.local_address().expect("the bound address");
        tokio::spawn(server.serve(app()));
        address
    })
}

// thousands of connections a second would run out of ports in TIME_WAIT, so each one is reset
fn close_at_once(stream: &TcpStream) {
    #[allow(deprecated)] // only deprecated for blocking on drop, which a zero timeout never does
    stream.set_linger(Some(Duration::ZERO)).expect("SO_LINGER");
}

async fn send_on_new_connection(address: SocketAddr) -> StatusCode {
    let stream = open_stream(address).await;
    close_at_once(&stream);
    send(
        &mut handshake(stream).await,
        Method::GET,
        "/",
        &Bytes::new(),
    )
    .await
}

fn upload_head(content_length: usize, connection: &str) -> String {
    format!(
        "POST /upload HTTP/1.1\r\nhost: localhost\r\nconnection: {connection}\r\ncontent-length: {content_length}\r\n\r\n"
    )
}

// sent on a connection of its own, which the server closes after answering
async fn send_head(address: SocketAddr, head: &str) -> String {
    let mut stream = open_stream(address).await;
    close_at_once(&stream);
    stream
        .write_all(head.as_bytes())
        .await
        .expect("the request head");
    // no shutdown of the write half, which would close gracefully and leave the client's port in TIME_WAIT
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("the response");
    String::from_utf8_lossy(&response).into_owned()
}

fn http(criterion: &mut Criterion) {
    let runtime = runtime();
    let address = start(&runtime);
    let empty = Bytes::new();
    let upload = Bytes::from(vec![b'a'; MEBIBYTE]);
    // the same exchange answered with a 200, so the two differ only in what the server does
    let closing = upload_head(0, "close");
    let too_large = upload_head(TOO_LARGE, "keep-alive");
    runtime.block_on(async {
        let mut sender = connect(address).await;
        assert_eq!(
            send(&mut sender, Method::GET, "/", &empty).await,
            StatusCode::OK
        );
        assert_eq!(
            send(&mut sender, Method::POST, "/upload", &upload).await,
            StatusCode::OK
        );
        assert_eq!(send_on_new_connection(address).await, StatusCode::OK);
        let answered = send_head(address, &closing).await;
        assert!(answered.starts_with("HTTP/1.1 200"), "{answered}");
        let refused = send_head(address, &too_large).await;
        assert!(refused.starts_with("HTTP/1.1 413"), "{refused}");
    });

    let mut group = criterion.benchmark_group("server");
    group.bench_function("get/keep_alive", |bencher| {
        bencher.to_async(&runtime).iter_custom(|iterations| {
            let empty = &empty;
            async move {
                let mut sender = connect(address).await;
                let started = Instant::now();
                for _ in 0..iterations {
                    black_box(send(&mut sender, Method::GET, "/", empty).await);
                }
                started.elapsed()
            }
        });
    });
    group.bench_function("get/new_connection", |bencher| {
        bencher
            .to_async(&runtime)
            .iter(|| send_on_new_connection(address));
    });
    group.bench_function("post/connection_close", |bencher| {
        bencher
            .to_async(&runtime)
            .iter(|| send_head(address, &closing));
    });
    group.bench_function("body_too_large", |bencher| {
        bencher
            .to_async(&runtime)
            .iter(|| send_head(address, &too_large));
    });
    group.throughput(Throughput::Bytes(MEBIBYTE as u64));
    group.bench_function("body/1_mib", |bencher| {
        bencher.to_async(&runtime).iter_custom(|iterations| {
            let upload = &upload;
            async move {
                let mut sender = connect(address).await;
                let started = Instant::now();
                for _ in 0..iterations {
                    black_box(send(&mut sender, Method::POST, "/upload", upload).await);
                }
                started.elapsed()
            }
        });
    });
    group.finish();
}

#[cfg(feature = "multipart")]
async fn send_typed(
    sender: &mut SendRequest<Full<Bytes>>,
    path: &str,
    content_type: &str,
    body: &Bytes,
) -> StatusCode {
    let request = http::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(http::header::CONTENT_TYPE, content_type)
        .body(Full::new(body.clone()))
        .expect("a valid request");
    exchange(sender, request).await
}

#[cfg(feature = "multipart")]
fn multipart_body(file_size: usize) -> Bytes {
    let mut body = format!(
        "--{FORM_BOUNDARY}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\n\r\n"
    )
    .into_bytes();
    body.resize(body.len() + file_size, b'a');
    body.extend_from_slice(format!("\r\n--{FORM_BOUNDARY}--\r\n").as_bytes());
    Bytes::from(body)
}

// a file a form keeps in memory, then one it writes to disk
#[cfg(feature = "multipart")]
fn forms(criterion: &mut Criterion) {
    let runtime = runtime();
    let address = start(&runtime);
    let content_type = format!("multipart/form-data; boundary={FORM_BOUNDARY}");
    let mut group = criterion.benchmark_group("server");
    for (name, file_size) in [
        ("multipart/1_mib_file", MEBIBYTE - 64),
        ("multipart/16_mib_file", 16 * MEBIBYTE),
    ] {
        let body = multipart_body(file_size);
        runtime.block_on(async {
            let mut sender = connect(address).await;
            assert_eq!(
                send_typed(&mut sender, "/form", &content_type, &body).await,
                StatusCode::OK,
                "{name}"
            );
        });
        group.throughput(Throughput::Bytes(body.len() as u64));
        group.bench_function(name, |bencher| {
            bencher.to_async(&runtime).iter_custom(|iterations| {
                let (body, content_type) = (&body, &content_type);
                async move {
                    let mut sender = connect(address).await;
                    let started = Instant::now();
                    for _ in 0..iterations {
                        black_box(send_typed(&mut sender, "/form", content_type, body).await);
                    }
                    started.elapsed()
                }
            });
        });
    }
    group.finish();
}

#[cfg(feature = "multipart")]
criterion_group!(benches, http, forms);
#[cfg(not(feature = "multipart"))]
criterion_group!(benches, http);
