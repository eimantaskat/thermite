use serde::Deserialize;
use serde_json::Value;
#[cfg(not(feature = "multipart"))]
use serde_json::json;
use thermite::{
    App, Field, Form, Model, Schema, StatusCode, TestClient, TestMultipart, UnknownFields,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
}

#[derive(Deserialize)]
#[allow(dead_code, reason = "only whether the route is added matters")]
struct Upload {
    file: Value,
}

impl Model for Upload {
    fn fields() -> Vec<Field> {
        vec![Field::new("file", Schema::file())]
    }

    fn unknown_fields() -> UnknownFields {
        UnknownFields::Ignore
    }
}

async fn client() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new().post("/login", |Form(login): Form<Login>| async move {
        login.username
    })?;
    Ok(TestClient::start(app).await?)
}

#[cfg(not(feature = "multipart"))]
#[tokio::test]
async fn answers_415_to_a_multipart_form_without_the_multipart_feature() -> TestResult {
    let client = client().await?;
    let form = TestMultipart::new().text("username", "ada");

    let multipart = client.post("/login").multipart(&form).send().await?;
    let urlencoded = client
        .post("/login")
        .form([("username", "ada")])
        .send()
        .await?;

    assert_eq!(multipart.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        multipart.json::<Value>()?,
        json!({"detail": "Unsupported Media Type. Expected application/x-www-form-urlencoded."})
    );
    assert_eq!(urlencoded.status(), StatusCode::OK);
    assert_eq!(urlencoded.text()?, "ada");
    client.stop().await;
    Ok(())
}

#[cfg(feature = "multipart")]
#[tokio::test]
async fn reads_a_multipart_form_with_the_multipart_feature() -> TestResult {
    let client = client().await?;
    let form = TestMultipart::new().text("username", "ada");

    let multipart = client.post("/login").multipart(&form).send().await?;

    assert_eq!(multipart.status(), StatusCode::OK);
    assert_eq!(multipart.text()?, "ada");
    client.stop().await;
    Ok(())
}

#[cfg(not(feature = "multipart"))]
#[test]
fn refuses_a_form_holding_a_file_without_the_multipart_feature() {
    use thermite::RouteError;

    let added = App::new().post("/upload", |_: Form<Upload>| async { "" });

    let expected = RouteError::FileNeedsMultipart {
        path: "/upload".to_owned(),
        name: "file".to_owned(),
    };
    assert_eq!(
        expected.to_string(),
        "form field `file` of `/upload` is a file, which needs the `multipart` feature"
    );
    assert_eq!(added.err(), Some(expected));
}

#[cfg(feature = "multipart")]
#[test]
fn adds_a_form_holding_a_file_with_the_multipart_feature() {
    let added = App::new().post("/upload", |_: Form<Upload>| async { "" });

    assert!(added.is_ok());
}
