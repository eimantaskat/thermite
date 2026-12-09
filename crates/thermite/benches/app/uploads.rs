use criterion::{Criterion, Throughput, criterion_group};
use serde::Deserialize;
use thermite::http::header::CONTENT_TYPE;
use thermite::{App, Form, InputLimits, Method, Model, Route, StatusCode, UploadFile};

use crate::support::{bench_send, request, runtime, start};

const MEBIBYTE: usize = 1024 * 1024;
const BOUNDARY: &str = "bench-boundary";

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    title: String,
    note: String,
    file: UploadFile,
}

async fn upload(Form(upload): Form<Upload>) -> String {
    (upload.title.len() + upload.note.len() + upload.file.size()).to_string()
}

fn body(file: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in [("title", "report"), ("note", "for june")] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\n\
             content-type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn uploads(criterion: &mut Criterion) {
    let runtime = runtime();
    let app = App::new()
        .routes([Route::new(Method::POST, "/upload", upload)
            .body_limit(17 * MEBIBYTE)
            .input_limits(InputLimits::default().with_file_size_limit(16 * MEBIBYTE))])
        .expect("routes that register");
    let server = start(&runtime, app);

    let mut group = criterion.benchmark_group("uploads");
    // under the form's memory limit, then past it, where a file goes to disk
    for (name, size) in [
        ("multipart/1_kib_file", 1024),
        ("multipart/512_kib_file", MEBIBYTE / 2),
        ("multipart/16_mib_file", 16 * MEBIBYTE),
    ] {
        let form = thermite::Bytes::from(body(&vec![b'a'; size]));
        group.throughput(Throughput::Bytes(form.len() as u64));
        bench_send(&mut group, &runtime, name, &server, StatusCode::OK, || {
            request(
                thermite::http::Request::post("/upload").header(
                    CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                ),
                form.clone(),
            )
        });
    }
    group.finish();
}

criterion_group!(benches, uploads);
