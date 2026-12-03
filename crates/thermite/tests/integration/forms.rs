use std::error::Error;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::http::header::CONTENT_TYPE;
use thermite::{App, Form, Json, Model, StatusCode, TestClient};

#[cfg(feature = "openapi")]
use crate::support::with_docs;
use crate::support::{RunningServer, TestResult};

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    password: String,
    #[model(default = false)]
    remember: bool,
    #[model(default = Vec::<i64>::new())]
    scopes: Vec<i64>,
}

fn login_app() -> Result<App, Box<dyn Error>> {
    Ok(App::new().post(
        "/login",
        |Form(login): Form<Login>| async move { Json(login) },
    )?)
}

#[tokio::test]
async fn reads_a_model_from_a_form_body() -> TestResult {
    let client = TestClient::start(login_app()?).await?;

    let response = client
        .post("/login")
        .form([
            ("username", "ada lovelace"),
            ("password", "p&ss=word"),
            ("remember", "true"),
            ("scopes", "1"),
            ("scopes", "2"),
        ])
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>()?,
        json!({
            "username": "ada lovelace",
            "password": "p&ss=word",
            "remember": true,
            "scopes": [1, 2]
        })
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_missing_and_invalid_form_fields_with_fastapi_422() -> TestResult {
    let client = TestClient::start(login_app()?).await?;

    let response = client
        .post("/login")
        .form([("username", "ada"), ("password", ""), ("scopes", "x")])
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<Value>()?,
        json!({"detail": [
            {
                "type": "missing",
                "loc": ["body", "password"],
                "msg": "Field required",
                "input": {"username": "ada", "scopes": ["x"]}
            },
            {
                "type": "int_parsing",
                "loc": ["body", "scopes", 0],
                "msg": "Input should be a valid integer, unable to parse string as an integer",
                "input": "x"
            }
        ]})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_415_to_a_json_body_or_a_form_without_its_media_type() -> TestResult {
    let client = TestClient::start(login_app()?).await?;

    let json_body = client
        .post("/login")
        .json(&json!({"username": "ada", "password": "secret"}))
        .send()
        .await?;
    let untyped = client
        .post("/login")
        .body("username=ada&password=secret")
        .send()
        .await?;
    let empty = client.post("/login").send().await?;

    for response in [json_body, untyped] {
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            response.json::<Value>()?,
            json!({"detail": if cfg!(feature = "multipart") {
                "Unsupported Media Type. Expected application/x-www-form-urlencoded or multipart/form-data."
            } else {
                "Unsupported Media Type. Expected application/x-www-form-urlencoded."
            }})
        );
    }
    assert_eq!(empty.status(), StatusCode::UNPROCESSABLE_ENTITY);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_400_to_a_form_with_a_bad_escape_or_bad_utf8() -> TestResult {
    let client = TestClient::start(login_app()?).await?;
    let send = |body: &'static [u8]| {
        client
            .post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
    };

    let bad_escape = send(b"username=ada&password=100%").await?;
    let bad_utf8 = send(b"username=ada&password=%FF").await?;
    let raw_latin1 = send(b"username=ad\xe9&password=x").await?;

    assert_eq!(bad_escape.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_escape.json::<Value>()?,
        json!({"detail": "Invalid percent escape in the form."})
    );
    for response in [bad_utf8, raw_latin1] {
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.json::<Value>()?,
            json!({"detail": "Invalid UTF-8 in the form."})
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_browser_form_post_reaches_the_handler_over_the_wire() -> TestResult {
    let server = RunningServer::start(login_app()?).await?;

    let response = reqwest::Client::new()
        .post(server.url("/login"))
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("username=ada&password=%C3%A9t%C3%A9")
        .send()
        .await?;
    let status = response.status();
    let body: Value = serde_json::from_slice(&response.bytes().await?)?;
    server.stop().await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["password"], "été");
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_a_form_body_under_its_media_type() -> TestResult {
    let client = TestClient::start(with_docs(login_app()?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    assert_eq!(
        document["paths"]["/login"]["post"]["requestBody"],
        json!({
            "content": {
                "application/x-www-form-urlencoded": {
                    "schema": {"$ref": "#/components/schemas/Login"}
                }
            },
            "required": true
        })
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_test_client_encodes_any_text_so_it_reads_back_the_same() -> TestResult {
    let client = TestClient::start(login_app()?).await?;
    let tricky = "a&b=c + 100% *-._~ été";

    let response = client
        .post("/login")
        .form(vec![
            ("username".to_owned(), tricky.to_owned()),
            ("password".to_owned(), "=".to_owned()),
        ])
        .send()
        .await?;

    assert_eq!(response.json::<Value>()?["username"], tricky);
    assert_eq!(response.json::<Value>()?["password"], "=");
    client.stop().await;
    Ok(())
}
