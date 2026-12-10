// ANCHOR: imports
use std::error::Error;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thermite::{
    App, Form, HttpError, InputLimits, Json, Model, RouteError, Server, StatusCode, UploadFile,
    post, routes,
};
use tokio::io::{AsyncBufReadExt, BufReader};
// ANCHOR_END: imports

// ANCHOR: upload
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    file: UploadFile,
}

#[derive(Serialize, Model)]
struct Uploaded {
    filename: String,
    content_type: Option<String>,
    size: usize,
}

impl Uploaded {
    fn of(file: &UploadFile) -> Self {
        Self {
            filename: file.filename().to_owned(),
            content_type: file.content_type().map(str::to_owned),
            size: file.size(),
        }
    }
}

#[post("/files")]
async fn upload(Form(upload): Form<Upload>) -> Json<Uploaded> {
    Json(Uploaded::of(&upload.file))
}
// ANCHOR_END: upload

// ANCHOR: many
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Report {
    title: String,
    #[model(default)]
    attachments: Vec<UploadFile>,
    cover: Option<UploadFile>,
}

#[derive(Serialize, Model)]
struct Received {
    title: String,
    attachments: Vec<Uploaded>,
    cover: Option<Uploaded>,
}

#[post("/reports")]
async fn create_report(Form(report): Form<Report>) -> Json<Received> {
    Json(Received {
        title: report.title,
        attachments: report.attachments.iter().map(Uploaded::of).collect(),
        cover: report.cover.as_ref().map(Uploaded::of),
    })
}
// ANCHOR_END: many

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    App::new().routes(routes![upload, create_report, upload_video, count_lines])
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    Server::bind("127.0.0.1:8000").await?.serve(app()?).await?;
    Ok(())
}
// ANCHOR_END: app

// ANCHOR: limits
const LARGEST_VIDEO: usize = 50 * 1024 * 1024;

// room for the form's text fields and part headers beside the file, and the time to send it all
#[post(
    "/videos",
    body_limit = LARGEST_VIDEO + 64 * 1024,
    body_read_timeout = Duration::from_secs(600),
    input_limits = InputLimits::default().with_file_size_limit(LARGEST_VIDEO)
)]
async fn upload_video(Form(upload): Form<Upload>) -> Json<Uploaded> {
    Json(Uploaded::of(&upload.file))
}
// ANCHOR_END: limits

// ANCHOR: read
#[post(
    "/lines",
    body_limit = LARGEST_VIDEO + 64 * 1024,
    input_limits = InputLimits::default().with_file_size_limit(LARGEST_VIDEO)
)]
async fn count_lines(Form(upload): Form<Upload>) -> Result<String, HttpError> {
    let unreadable = |_| {
        HttpError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The file could not be read",
        )
    };
    let mut lines = BufReader::new(upload.file.reader()).split(b'\n');
    let mut count = 0;
    while lines.next_segment().await.map_err(unreadable)?.is_some() {
        count += 1;
    }
    Ok(count.to_string())
}
// ANCHOR_END: read

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{TestClient, TestMultipart};

    use super::*;

    #[tokio::test]
    async fn reads_an_uploaded_file() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let form = TestMultipart::new().file("file", "notes.txt", "text/plain", "hello");

        let response = client.post("/files").multipart(&form).send().await?;

        assert_eq!(
            response.text()?,
            r#"{"filename":"notes.txt","content_type":"text/plain","size":5}"#
        );
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers and parts of the schema as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{DocsPaths, StatusCode, TestClient, TestMultipart, Value};

    use super::*;

    #[tokio::test]
    async fn reads_text_and_any_number_of_files() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let form = TestMultipart::new()
            .text("title", "June")
            .file("attachments", "a.csv", "text/csv", "1,2")
            .file("attachments", "b.csv", "text/csv", "3,4,5");
        let bare = TestMultipart::new().text("title", "July");

        let full = client.post("/reports").multipart(&form).send().await?;
        let none = client.post("/reports").multipart(&bare).send().await?;

        assert_eq!(
            full.text()?,
            concat!(
                r#"{"title":"June","attachments":["#,
                r#"{"filename":"a.csv","content_type":"text/csv","size":3},"#,
                r#"{"filename":"b.csv","content_type":"text/csv","size":5}"#,
                r#"],"cover":null}"#
            )
        );
        assert_eq!(
            none.text()?,
            r#"{"title":"July","attachments":[],"cover":null}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_file_past_its_limit_is_answered_with_413() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let file = |size: usize| TestMultipart::new().file("file", "a.bin", "", vec![0; size]);
        let send = |path: &'static str, size: usize| {
            let form = file(size);
            let client = &client;
            async move { client.post(path).multipart(&form).send().await }
        };

        let at_default = send("/files", 1024 * 1024).await?;
        let past_default = send("/files", 1024 * 1024 + 1).await?;
        let at_video = send("/videos", LARGEST_VIDEO).await?;
        let past_video = send("/videos", LARGEST_VIDEO + 1).await?;
        let past_body = send("/videos", LARGEST_VIDEO + 64 * 1024).await?;

        assert_eq!(at_default.status(), StatusCode::OK);
        assert_eq!(past_default.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            past_default.text()?,
            r#"{"detail":"File exceeded maximum size of 1024KB."}"#
        );
        assert_eq!(at_video.status(), StatusCode::OK);
        assert_eq!(past_video.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            past_video.text()?,
            r#"{"detail":"File exceeded maximum size of 51200KB."}"#
        );
        assert_eq!(past_body.text()?, r#"{"detail":"Content Too Large"}"#);
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn reads_a_file_kept_on_disk_a_piece_at_a_time() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let lines = "a line\n".repeat(300_000);
        let form = TestMultipart::new().file("file", "log.txt", "text/plain", lines);

        let response = client.post("/lines").multipart(&form).send().await?;

        assert_eq!(response.text()?, "300000");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_list_a_multipart_body() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            openapi["paths"]["/files"]["post"]["requestBody"]["content"],
            json!({
              "multipart/form-data": {
                "schema": {"$ref": "#/components/schemas/Upload"}
              }
            })
        );
        assert_eq!(
            openapi["components"]["schemas"]["Upload"]["properties"]["file"],
            json!({
              "type": "string",
              "contentMediaType": "application/octet-stream",
              "title": "File"
            })
        );
        client.stop().await;
        Ok(())
    }
}
