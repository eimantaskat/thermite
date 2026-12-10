use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::http::HeaderValue;
use thermite::http::header::CONTENT_TYPE;
use thermite::{
    App, Form, InputLimits, Json, Method, Model, Next, Request, Response, Route, RouteError,
    Server, StatusCode, TestClient, TestMultipart, UploadFile, read_whole_body,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::support::{RunningServer, TestResult};

const MIB: usize = 1024 * 1024;
const BOUNDARY: &str = "large-upload-boundary";

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    title: String,
    file: UploadFile,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Note {
    title: String,
}

// a directory of its own, removed when the test ends
struct UploadDirectory(PathBuf);

impl UploadDirectory {
    fn new() -> Self {
        static CREATED: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "thermite-uploads-{}-{}",
            std::process::id(),
            CREATED.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).ok();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn file_count(&self) -> usize {
        std::fs::read_dir(&self.0).map_or(0, Iterator::count)
    }

    // a refused file can outlive the answer for a moment, while a write on a blocking thread still holds it and Windows deletes it only once closed
    async fn file_count_once_closed(&self) -> usize {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.file_count() > 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.file_count()
    }
}

impl Drop for UploadDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// a byte for each position, so a file read back out of order would not match
fn content(length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| u8::try_from(index % 251).unwrap_or_default())
        .collect()
}

async fn describe(Form(upload): Form<Upload>) -> Json<Value> {
    let file = &upload.file;
    let whole = file.bytes().await.map(|bytes| bytes.to_vec());
    let mut read = Vec::new();
    let read_back = file.reader().read_to_end(&mut read).await.map(|_| read);
    let size = file.size();
    Json(json!({
        "title": upload.title,
        "on_disk": file.in_memory().is_none(),
        "size": size,
        "intact": whole.ok() == Some(content(size)) && read_back.ok() == Some(content(size)),
    }))
}

async fn note(Form(note): Form<Note>) -> String {
    note.title
}

fn app(directory: &UploadDirectory) -> Result<App, RouteError> {
    let limits = InputLimits::default().with_file_size_limit(4 * MIB);
    App::new().upload_directory(directory.path()).routes([
        Route::new(Method::POST, "/upload", describe)
            .body_limit(5 * MIB)
            .input_limits(limits),
        Route::new(Method::POST, "/note", note),
    ])
}

fn body(title: &str, file: &[u8]) -> Vec<u8> {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\n{title}\r\n\
         --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn content_type() -> String {
    format!("multipart/form-data; boundary={BOUNDARY}")
}

#[tokio::test]
async fn a_file_past_the_files_memory_limit_is_kept_on_disk_until_dropped() -> TestResult {
    let directory = UploadDirectory::new();
    let client = TestClient::start(app(&directory)?).await?;

    for (size, on_disk) in [(1000, false), (3 * MIB, true)] {
        let form = TestMultipart::new().text("title", "report").file(
            "file",
            "a.bin",
            "application/octet-stream",
            content(size),
        );
        let response = client.post("/upload").multipart(&form).send().await?;

        assert_eq!(
            response.json::<Value>()?,
            json!({"title": "report", "on_disk": on_disk, "size": size, "intact": true})
        );
        assert_eq!(directory.file_count(), 0);
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_file_is_refused_one_byte_past_its_limit_while_it_arrives() -> TestResult {
    let directory = UploadDirectory::new();
    let client = TestClient::start(app(&directory)?).await?;
    let send = |size: usize| {
        let form = TestMultipart::new().text("title", "report").file(
            "file",
            "a.bin",
            "application/octet-stream",
            content(size),
        );
        client.post("/upload").multipart(&form).send()
    };

    let at_limit = send(4 * MIB).await?;
    let past_limit = send(4 * MIB + 1).await?;

    assert_eq!(at_limit.json::<Value>()?["intact"], true);
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "File exceeded maximum size of 4096KB."})
    );
    assert_eq!(directory.file_count_once_closed().await, 0);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn text_is_bounded_by_the_field_size_limit_whatever_the_files_memory_limit() -> TestResult {
    let limits = InputLimits::default()
        .with_file_memory_limit(1)
        .with_field_size_limit(20);
    let app = App::new().routes([Route::new(Method::POST, "/note", note).input_limits(limits)])?;
    let client = TestClient::start(app).await?;
    let send = |title: &'static str| {
        let form = TestMultipart::new().text("title", title);
        client.post("/note").multipart(&form).send()
    };

    let at_limit = send("01234567890123456789").await?;
    let past_limit = send("01234567890123456789a").await?;

    assert_eq!(at_limit.text()?, "01234567890123456789");
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Part exceeded maximum size of 20 bytes."})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_file_past_the_memory_limit_of_a_route_taking_no_files_is_refused() -> TestResult {
    let limits = InputLimits::default().with_file_memory_limit(10);
    let app = App::new().routes([Route::new(Method::POST, "/note", note).input_limits(limits)])?;
    let client = TestClient::start(app).await?;
    let send = |size: usize| {
        let form = TestMultipart::new().text("title", "a").file(
            "file",
            "a.bin",
            "application/octet-stream",
            content(size),
        );
        client.post("/note").multipart(&form).send()
    };

    let at_limit = send(10).await?;
    let past_limit = send(11).await?;

    // read, then refused by the model, which has no such field
    assert_eq!(at_limit.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(past_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Files exceeded maximum size in memory of 10 bytes."})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn part_headers_past_their_limit_are_refused_with_413() -> TestResult {
    let limits = InputLimits::default().with_part_header_size_limit(200);
    let app = App::new().routes([Route::new(Method::POST, "/note", note).input_limits(limits)])?;
    let server = RunningServer::start(app).await?;
    let client = reqwest::Client::new();
    let form = |padding: usize| {
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"title\"\r\nX-Padding: {}\r\n\r\nhi\r\n--{BOUNDARY}--\r\n",
            "p".repeat(padding)
        )
    };
    // the boundary line, the two header lines and the blank line after them
    let fixed = form(0).find("hi").unwrap_or_default();

    let mut answers = Vec::new();
    for padding in [200 - fixed, 201 - fixed] {
        let response = client
            .post(server.url("/note"))
            .header(CONTENT_TYPE, content_type())
            .body(form(padding))
            .send()
            .await?;
        answers.push((response.status(), response.text().await?));
    }
    server.stop().await?;

    assert_eq!(answers[0], (StatusCode::OK, "hi".to_owned()));
    assert_eq!(
        answers[1],
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            r#"{"detail":"Part headers exceeded maximum size of 200 bytes."}"#.to_owned()
        )
    );
    Ok(())
}

#[tokio::test]
async fn an_upload_past_the_disk_limit_answers_503() -> TestResult {
    let directory = UploadDirectory::new();
    let limits = InputLimits::default().with_file_memory_limit(0);
    let app = App::new()
        .upload_directory(directory.path())
        .upload_disk_limit(1000)
        .routes([Route::new(Method::POST, "/upload", describe).input_limits(limits)])?;
    let client = TestClient::start(app).await?;
    let send = |size: usize| {
        let form = TestMultipart::new().text("title", "a").file(
            "file",
            "a.bin",
            "application/octet-stream",
            content(size),
        );
        client.post("/upload").multipart(&form).send()
    };

    let at_limit = send(1000).await?;
    let past_limit = send(1001).await?;
    let unlimited = App::new()
        .upload_directory(directory.path())
        .upload_disk_limit(None)
        .routes([Route::new(Method::POST, "/upload", describe).input_limits(limits)])?;
    let unlimited = TestClient::start(unlimited).await?;
    let form = TestMultipart::new().text("title", "a").file(
        "file",
        "a.bin",
        "application/octet-stream",
        content(MIB),
    );
    let large = unlimited.post("/upload").multipart(&form).send().await?;

    assert_eq!(at_limit.json::<Value>()?["on_disk"], true);
    assert_eq!(past_limit.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        past_limit.json::<Value>()?,
        json!({"detail": "Service Unavailable"})
    );
    assert_eq!(large.json::<Value>()?["intact"], true);
    assert_eq!(directory.file_count_once_closed().await, 0);
    client.stop().await;
    unlimited.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_app_whose_routes_take_files_does_not_start_without_a_directory_for_them() -> TestResult
{
    let directory = UploadDirectory::new();
    let missing = directory.path().join("missing");

    let taking_files = App::new()
        .upload_directory(&missing)
        .post("/upload", describe)?;
    let taking_text = App::new().upload_directory(&missing).post("/note", note)?;

    let error = TestClient::start(taking_files).await.err();
    let cause = error
        .as_ref()
        .and_then(Error::source)
        .map(ToString::to_string);
    assert!(
        cause
            .as_deref()
            .is_some_and(|cause| cause.starts_with("the upload directory `")
                && cause.contains("can't hold temporary files")),
        "{cause:?}"
    );
    TestClient::start(taking_text).await?.stop().await;
    Ok(())
}

// what each request's body looked like to a middleware
fn recording_app(seen: &'static Mutex<Vec<usize>>) -> Result<App, Box<dyn Error>> {
    Ok(App::new()
        .middleware(move |request: Request, next: Next| async move {
            seen.lock()
                .map(|mut seen| seen.push(request.body().len()))
                .ok();
            next.run(request).await
        })
        .post("/note", note)?)
}

#[tokio::test]
async fn a_middleware_sees_an_empty_body_for_a_form_read_as_it_arrives() -> TestResult {
    static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let server = RunningServer::start(recording_app(&SEEN)?).await?;
    let client = reqwest::Client::new();

    let multipart = client
        .post(server.url("/note"))
        .header(CONTENT_TYPE, content_type())
        .body(format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhi\r\n--{BOUNDARY}--\r\n"
        ))
        .send()
        .await?;
    let urlencoded = client
        .post(server.url("/note"))
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("title=hi")
        .send()
        .await?;
    let multipart_text = multipart.text().await?;
    let urlencoded_text = urlencoded.text().await?;
    server.stop().await?;

    assert_eq!(multipart_text, "hi");
    assert_eq!(urlencoded_text, "hi");
    assert_eq!(*SEEN.lock().map_err(|error| error.to_string())?, [0, 8]);
    Ok(())
}

#[tokio::test]
async fn the_request_timeout_runs_once_the_body_read_timeout_has_passed_though_nothing_read_the_form()
-> TestResult {
    let app = App::new()
        .middleware(|request: Request, next: Next| async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            next.run(request).await
        })
        .post("/note", note)?;
    let server = RunningServer::start_with(app, |server: Server| {
        server
            .with_body_read_timeout(Duration::from_millis(300))
            .with_request_timeout(Duration::from_millis(300))
    })
    .await?;
    let started = std::time::Instant::now();

    let response = reqwest::Client::new()
        .post(server.url("/note"))
        .header(CONTENT_TYPE, content_type())
        .body(note_body())
        .send()
        .await?;
    let elapsed = started.elapsed();
    server.stop().await?;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
    Ok(())
}

async fn answer_of_server(
    server: &RunningServer,
    body: &[u8],
    content_type: &str,
) -> Result<(StatusCode, String), Box<dyn Error>> {
    let response = reqwest::Client::new()
        .post(server.url("/upload"))
        .header(CONTENT_TYPE, content_type)
        .body(body.to_vec())
        .send()
        .await?;
    Ok((response.status(), response.text().await?))
}

#[tokio::test]
async fn the_test_client_answers_a_form_read_as_it_arrives_as_the_server_does() -> TestResult {
    let directory = UploadDirectory::new();
    let server = RunningServer::start(app(&directory)?).await?;
    let client = TestClient::start(app(&directory)?).await?;
    let content_type = content_type();
    // a body past its limit is left out: the server refuses its declared length before reading it and closes the connection, where the test client has the whole body and answers it
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (body("small", &content(100)), &content_type),
        (body("large", &content(3 * MIB)), &content_type),
        (body("too large", &content(4 * MIB + 1)), &content_type),
        (body("no boundary", b"x"), "multipart/form-data"),
        (b"garbage".to_vec(), &content_type),
        (Vec::new(), &content_type),
    ];

    for (body, content_type) in cases {
        let in_process = client
            .post("/upload")
            .header(CONTENT_TYPE, content_type)
            .body(body.clone())
            .send()
            .await?;
        let over_the_wire = answer_of_server(&server, &body, content_type).await?;

        assert_eq!(
            (in_process.status(), in_process.text()?.to_owned()),
            over_the_wire
        );
    }
    client.stop().await;
    server.stop().await?;
    assert_eq!(directory.file_count_once_closed().await, 0);
    Ok(())
}

async fn send_slowly(
    server: &RunningServer,
    pieces: &[&[u8]],
    pause: Duration,
) -> Result<String, Box<dyn Error>> {
    send_slowly_to(server, "/note", pieces, pause).await
}

// a request written by hand, so its body can arrive in pieces and pause between them
async fn send_slowly_to(
    server: &RunningServer,
    target: &str,
    pieces: &[&[u8]],
    pause: Duration,
) -> Result<String, Box<dyn Error>> {
    let address = server.url("").trim_start_matches("http://").to_owned();
    let (mut reader, mut writer) = TcpStream::connect(address).await?.into_split();
    // read as it comes, since writing after the server has closed may reset the connection and lose its answer
    let reading = tokio::spawn(async move {
        let mut response = Vec::new();
        let _ = reader.read_to_end(&mut response).await;
        response
    });
    let head = format!(
        "POST {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: {}\r\n\
         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        content_type()
    );
    writer.write_all(head.as_bytes()).await?;
    for piece in pieces {
        tokio::time::sleep(pause).await;
        let chunk = [format!("{:x}\r\n", piece.len()).as_bytes(), piece, b"\r\n"].concat();
        // the server may already have answered and closed
        if writer.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = writer.write_all(b"0\r\n\r\n").await;
    let response = reading.await?;
    Ok(String::from_utf8_lossy(&response).into_owned())
}

fn note_body() -> Vec<u8> {
    format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nslow\r\n--{BOUNDARY}--\r\n"
    )
    .into_bytes()
}

#[tokio::test]
async fn the_request_timeout_starts_once_a_form_read_as_it_arrives_has_ended() -> TestResult {
    let app = App::new().post("/note", note)?;
    let server = RunningServer::start_with(app, |server: Server| {
        server.with_request_timeout(Duration::from_millis(300))
    })
    .await?;
    let body = note_body();
    let pieces: Vec<&[u8]> = body.chunks(body.len() / 4 + 1).collect();

    let response = send_slowly(&server, &pieces, Duration::from_millis(150)).await?;
    server.stop().await?;

    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.ends_with("slow"), "{response}");
    Ok(())
}

#[tokio::test]
async fn a_form_read_as_it_arrives_is_held_to_the_body_read_timeout_and_limit() -> TestResult {
    let app = App::new().routes([Route::new(Method::POST, "/note", note).body_limit(100)])?;
    let server = RunningServer::start_with(app, |server: Server| {
        server.with_body_read_timeout(Duration::from_millis(200))
    })
    .await?;
    let body = note_body();
    let (first, rest) = body.split_at(20);
    let large = [body.as_slice(), &[b' '; 100]].concat();

    let stalled = send_slowly(&server, &[first, rest], Duration::from_millis(400)).await?;
    let too_large = send_slowly(&server, &[&large], Duration::ZERO).await?;
    server.stop().await?;

    assert!(
        stalled.starts_with("HTTP/1.1 408 Request Timeout"),
        "{stalled}"
    );
    assert!(
        stalled.to_ascii_lowercase().contains("connection: close"),
        "{stalled}"
    );
    assert!(
        too_large.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{too_large}"
    );
    assert!(
        too_large.ends_with(r#"{"detail":"Content Too Large"}"#),
        "{too_large}"
    );
    Ok(())
}

#[tokio::test]
async fn a_form_read_as_it_arrives_answers_400_when_its_chunks_are_malformed() -> TestResult {
    let server = RunningServer::start(App::new().post("/note", note)?).await?;
    let address = server.url("").trim_start_matches("http://").to_owned();
    let mut stream = TcpStream::connect(address).await?;
    let request = format!(
        "POST /note HTTP/1.1\r\nHost: localhost\r\nContent-Type: {}\r\n\
         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n--{BOUNDARY}\r\nnot a chunk size\r\n\r\n",
        content_type()
    );

    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
    server.stop().await?;

    let response = String::from_utf8_lossy(&response);
    assert!(
        response.starts_with("HTTP/1.1 400 Bad Request"),
        "{response}"
    );
    Ok(())
}

#[tokio::test]
async fn a_form_declared_past_its_limit_is_refused_before_it_is_read() -> TestResult {
    let app = App::new().routes([Route::new(Method::POST, "/note", note).body_limit(100)])?;
    let server = RunningServer::start(app).await?;
    let address = server.url("").trim_start_matches("http://").to_owned();
    let mut stream = TcpStream::connect(address).await?;
    let head = format!(
        "POST /note HTTP/1.1\r\nHost: localhost\r\nContent-Type: {}\r\nContent-Length: 101\r\nConnection: close\r\n\r\n",
        content_type()
    );

    stream.write_all(head.as_bytes()).await?;
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
    server.stop().await?;

    let response = String::from_utf8_lossy(&response);
    assert!(
        response.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{response}"
    );
    Ok(())
}

#[tokio::test]
async fn a_form_read_as_it_arrives_is_answered_without_a_request_timeout() -> TestResult {
    let app = App::new().post("/note", note)?;
    let server =
        RunningServer::start_with(app, |server: Server| server.with_request_timeout(None)).await?;

    let response = reqwest::Client::new()
        .post(server.url("/note"))
        .header(CONTENT_TYPE, content_type())
        .body(note_body())
        .send()
        .await?;
    let text = response.text().await?;
    server.stop().await?;

    assert_eq!(text, "slow");
    Ok(())
}

#[tokio::test]
async fn a_form_read_as_it_arrives_answers_400_when_the_client_closes_its_side_before_it_ends()
-> TestResult {
    let server = RunningServer::start(App::new().post("/note", note)?).await?;
    let address = server.url("").trim_start_matches("http://").to_owned();
    let mut stream = TcpStream::connect(address).await?;
    let body = note_body();
    let head = format!(
        "POST /note HTTP/1.1\r\nHost: localhost\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
        content_type(),
        body.len()
    );

    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body[..20]).await?;
    stream.shutdown().await?;
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response)).await??;
    server.stop().await?;

    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    Ok(())
}

#[tokio::test]
async fn the_test_client_times_a_form_read_as_it_arrives_from_its_end_as_the_server_does()
-> TestResult {
    let timeout = Duration::from_millis(100);
    // the form is read only after this, as it is only once it has all arrived from a slow client
    let app = || {
        App::new()
            .middleware(move |request: Request, next: Next| async move {
                tokio::time::sleep(timeout * 2).await;
                next.run(request).await
            })
            .post("/note", note)
    };
    let server = RunningServer::start_with(app()?, |server: Server| {
        server.with_request_timeout(timeout)
    })
    .await?;
    let client = TestClient::start(app()?)
        .await?
        .with_request_timeout(timeout)?;
    let body = note_body();
    let pieces: Vec<&[u8]> = body.chunks(body.len() / 4 + 1).collect();

    let over_the_wire = send_slowly(&server, &pieces, timeout / 2).await?;
    let in_process = client
        .post("/note")
        .header(CONTENT_TYPE, content_type())
        .body(body.clone())
        .send()
        .await?;
    server.stop().await?;
    client.stop().await;

    assert!(
        over_the_wire.starts_with("HTTP/1.1 200 OK"),
        "{over_the_wire}"
    );
    assert!(over_the_wire.ends_with("slow"), "{over_the_wire}");
    assert_eq!(in_process.status(), StatusCode::OK);
    assert_eq!(in_process.text()?, "slow");
    Ok(())
}

#[tokio::test]
async fn a_form_read_as_it_arrives_is_held_to_its_routes_own_body_read_timeout() -> TestResult {
    let app =
        App::new()
            .routes([Route::new(Method::POST, "/note", note)
                .body_read_timeout(Duration::from_millis(200))])?;
    let server = RunningServer::start_with(app, |server: Server| {
        server.with_body_read_timeout(Duration::from_secs(5))
    })
    .await?;
    let body = note_body();
    let (first, rest) = body.split_at(20);

    let stalled = send_slowly(&server, &[first, rest], Duration::from_millis(400)).await?;
    let in_time = send_slowly(&server, &[first, rest], Duration::ZERO).await?;
    server.stop().await?;

    assert!(
        stalled.starts_with("HTTP/1.1 408 Request Timeout"),
        "{stalled}"
    );
    assert!(in_time.starts_with("HTTP/1.1 200 OK"), "{in_time}");
    Ok(())
}

#[tokio::test]
async fn the_test_client_holds_a_form_to_its_routes_body_read_timeout_as_the_server_does()
-> TestResult {
    let timeout = Duration::from_millis(100);
    // the form is left unread past the body read timeout and the request timeout after it
    let app = || {
        App::new()
            .middleware(move |request: Request, next: Next| async move {
                tokio::time::sleep(timeout * 6).await;
                next.run(request).await
            })
            .routes([
                Route::new(Method::POST, "/note", note).body_read_timeout(timeout),
                Route::new(Method::POST, "/server", note),
            ])
    };
    let server = RunningServer::start_with(app()?, |server: Server| {
        server.with_request_timeout(timeout * 2)
    })
    .await?;
    let client = TestClient::start(app()?)
        .await?
        .with_request_timeout(timeout * 2)?;
    let short_server = RunningServer::start_with(app()?, |server: Server| {
        server
            .with_request_timeout(timeout * 2)
            .with_body_read_timeout(timeout)
    })
    .await?;
    let short_client = TestClient::start(app()?)
        .await?
        .with_request_timeout(timeout * 2)?
        .with_body_read_timeout(timeout)?;

    let mut answers = Vec::new();
    for (server, client, path) in [
        (&server, &client, "/note"),
        (&server, &client, "/server"),
        (&short_server, &short_client, "/server"),
    ] {
        let in_process = client
            .post(path)
            .header(CONTENT_TYPE, content_type())
            .body(note_body())
            .send()
            .await?;
        let over_the_wire = reqwest::Client::new()
            .post(server.url(path))
            .header(CONTENT_TYPE, content_type())
            .body(note_body())
            .send()
            .await?;
        answers.push((in_process.status(), over_the_wire.status()));
    }
    server.stop().await?;
    short_server.stop().await?;
    client.stop().await;
    short_client.stop().await;

    assert_eq!(
        answers,
        [
            (
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::SERVICE_UNAVAILABLE
            ),
            (StatusCode::OK, StatusCode::OK),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::SERVICE_UNAVAILABLE
            ),
        ]
    );
    Ok(())
}

// reads the whole form first, as a middleware checking a signature over it would, and says how much it saw
async fn read_whole_and_report(mut request: Request, next: Next) -> Response {
    if let Err(error) = read_whole_body(&mut request).await {
        return error.into_response();
    }
    let seen = request.body().len();
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("x-seen", HeaderValue::from(seen));
    response
}

fn reading_whole(directory: &UploadDirectory) -> Result<App, RouteError> {
    Ok(app(directory)?.middleware(read_whole_and_report))
}

// sends a request on to the route its query names, `/upload?to=note` to `/note`, before reading it whole
fn rewriting_and_reading_whole(directory: &UploadDirectory) -> Result<App, RouteError> {
    Ok(
        app(directory)?.middleware(|mut request: Request, next: Next| async move {
            if let Some(target) = request
                .uri()
                .query()
                .and_then(|query| query.strip_prefix("to="))
                && let Ok(uri) = format!("/{target}").parse()
            {
                *request.uri_mut() = uri;
            }
            read_whole_and_report(request, next).await
        }),
    )
}

// a form padded after its end to exactly `length` bytes, as the parser skips what follows the last boundary
fn padded(form: Vec<u8>, length: usize) -> Vec<u8> {
    let padding = length.saturating_sub(form.len());
    [form, vec![b' '; padding]].concat()
}

fn upload_body() -> Vec<u8> {
    body("large", &content(MIB))
}

#[tokio::test]
async fn a_middleware_reads_a_form_whole_and_the_route_still_reads_it() -> TestResult {
    let directory = UploadDirectory::new();
    let server = RunningServer::start(reading_whole(&directory)?).await?;
    let client = TestClient::start(reading_whole(&directory)?).await?;
    let large = body("large", &content(2 * MIB));
    let expected = json!({"title": "large", "on_disk": true, "size": 2 * MIB, "intact": true});

    let in_process = client
        .post("/upload")
        .header(CONTENT_TYPE, content_type())
        .body(large.clone())
        .send()
        .await?;
    let over_the_wire = answer_of_server(&server, &large, &content_type()).await?;
    let note = client
        .post("/note")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("title=hi")
        .send()
        .await?;
    client.stop().await;
    server.stop().await?;

    assert_eq!(in_process.status(), StatusCode::OK);
    assert_eq!(in_process.headers()["x-seen"], large.len().to_string());
    assert_eq!(in_process.json::<Value>()?, expected);
    assert_eq!(over_the_wire.0, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&over_the_wire.1)?, expected);
    assert_eq!(note.text()?, "hi");
    assert_eq!(note.headers()["x-seen"], "8");
    assert_eq!(directory.file_count_once_closed().await, 0);
    Ok(())
}

#[tokio::test]
async fn a_form_a_middleware_reads_whole_is_held_to_the_servers_body_limit() -> TestResult {
    let directory = UploadDirectory::new();
    let server = RunningServer::start(reading_whole(&directory)?).await?;
    // the note route keeps the server's 2 MiB, sent without a declared length so the read finds the end
    let at_limit = padded(note_body(), 2 * MIB);
    let past_limit = padded(note_body(), 2 * MIB + 1);

    let read = send_slowly(&server, &[&at_limit], Duration::ZERO).await?;
    let refused = send_slowly(&server, &[&past_limit], Duration::ZERO).await?;
    server.stop().await?;

    let read = read.to_ascii_lowercase();
    assert!(read.contains(&format!("x-seen: {}", 2 * MIB)), "{read}");
    assert!(
        refused.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{refused}"
    );
    // answered by the middleware itself, before the route
    assert!(
        !refused.to_ascii_lowercase().contains("x-seen"),
        "{refused}"
    );
    Ok(())
}

#[tokio::test]
async fn a_form_a_middleware_reads_whole_is_held_to_a_routes_own_larger_body_limit() -> TestResult {
    let directory = UploadDirectory::new();
    let server = RunningServer::start(reading_whole(&directory)?).await?;
    let at_limit = padded(upload_body(), 5 * MIB);
    let past_limit = padded(upload_body(), 5 * MIB + 1);

    let read = send_slowly_to(&server, "/upload", &[&at_limit], Duration::ZERO).await?;
    let refused = send_slowly_to(&server, "/upload", &[&past_limit], Duration::ZERO).await?;
    server.stop().await?;

    assert!(read.starts_with("HTTP/1.1 200 OK"), "{read}");
    let read = read.to_ascii_lowercase();
    assert!(read.contains(&format!("x-seen: {}", 5 * MIB)), "{read}");
    assert!(
        refused.starts_with("HTTP/1.1 413 Payload Too Large"),
        "{refused}"
    );
    assert!(
        !refused.to_ascii_lowercase().contains("x-seen"),
        "{refused}"
    );
    assert_eq!(directory.file_count_once_closed().await, 0);
    Ok(())
}

#[tokio::test]
async fn a_form_read_whole_after_a_rewrite_is_held_to_the_smaller_of_the_two_limits() -> TestResult
{
    let directory = UploadDirectory::new();
    let server = RunningServer::start(rewriting_and_reading_whole(&directory)?).await?;
    // arriving for the 5 MiB route, the form is read whole, then the 2 MiB route refuses it
    let lowered_at = padded(note_body(), 2 * MIB);
    let lowered_past = padded(note_body(), 2 * MIB + 1);
    // arriving for the 2 MiB route, the read stops there, however much the route it goes to takes
    let kept_at = padded(upload_body(), 2 * MIB);
    let kept_past = padded(upload_body(), 2 * MIB + 1);

    let mut answers = Vec::new();
    for (target, body) in [
        ("/upload?to=note", &lowered_at),
        ("/upload?to=note", &lowered_past),
        ("/note?to=upload", &kept_at),
        ("/note?to=upload", &kept_past),
    ] {
        let answer = send_slowly_to(&server, target, &[body.as_slice()], Duration::ZERO).await?;
        let answer = answer.to_ascii_lowercase();
        let seen = answer
            .lines()
            .find_map(|line| line.strip_prefix("x-seen: "))
            .map(str::to_owned);
        answers.push((answer.lines().next().unwrap_or_default().to_owned(), seen));
    }
    server.stop().await?;

    let ok = "http/1.1 200 ok".to_owned();
    let too_large = "http/1.1 413 payload too large".to_owned();
    let at = Some((2 * MIB).to_string());
    assert_eq!(
        answers,
        [
            (ok.clone(), at.clone()),
            (too_large.clone(), Some((2 * MIB + 1).to_string())),
            (ok, at),
            (too_large, None),
        ]
    );
    assert_eq!(directory.file_count_once_closed().await, 0);
    Ok(())
}

#[tokio::test]
async fn a_form_a_middleware_reads_whole_is_held_to_the_body_read_timeout() -> TestResult {
    let directory = UploadDirectory::new();
    let server = RunningServer::start_with(reading_whole(&directory)?, |server: Server| {
        server.with_body_read_timeout(Duration::from_millis(200))
    })
    .await?;
    let body = note_body();
    let (first, rest) = body.split_at(20);

    let stalled = send_slowly(&server, &[first, rest], Duration::from_millis(400)).await?;
    let in_time = send_slowly(&server, &[first, rest], Duration::ZERO).await?;
    server.stop().await?;

    assert!(
        stalled.starts_with("HTTP/1.1 408 Request Timeout"),
        "{stalled}"
    );
    assert!(
        stalled.to_ascii_lowercase().contains("connection: close"),
        "{stalled}"
    );
    assert!(in_time.starts_with("HTTP/1.1 200 OK"), "{in_time}");
    assert!(
        in_time
            .to_ascii_lowercase()
            .contains(&format!("x-seen: {}", body.len())),
        "{in_time}"
    );
    Ok(())
}
