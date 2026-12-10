// ANCHOR: imports
use std::error::Error;

use serde::Deserialize;
use thermite::http::HeaderValue;
use thermite::{
    App, Form, Model, Next, Request, Response, RouteError, Server, UploadFile, post,
    read_whole_body, routes,
};
// ANCHOR_END: imports

// ANCHOR: middleware
async fn count_upload_bytes(mut request: Request, next: Next) -> Response {
    if !request.uri().path().starts_with("/uploads") {
        return next.run(request).await;
    }
    if let Err(error) = read_whole_body(&mut request).await {
        return error.into_response();
    }
    let bytes = request.body().len();
    tracing::info!(bytes, "upload received");
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("x-upload-bytes", HeaderValue::from(bytes));
    response
}
// ANCHOR_END: middleware

// ANCHOR: app
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    file: UploadFile,
}

#[post("/uploads")]
async fn upload(Form(upload): Form<Upload>) -> String {
    format!("{} bytes", upload.file.size())
}

fn app() -> Result<App, RouteError> {
    App::new()
        .middleware(count_upload_bytes)
        .routes(routes![upload])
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
    use thermite::{StatusCode, TestClient, TestMultipart};

    use super::*;

    #[tokio::test]
    async fn counts_the_form_and_still_reads_it() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;
        let form = TestMultipart::new().file("file", "notes.txt", "text/plain", "hello");

        let response = client.post("/uploads").multipart(&form).send().await?;
        let elsewhere = client.get("/").send().await?;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text()?, "5 bytes");
        let counted: usize = response.headers()["x-upload-bytes"].to_str()?.parse()?;
        assert!(counted > 5, "{counted}");
        assert!(!elsewhere.headers().contains_key("x-upload-bytes"));
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test
