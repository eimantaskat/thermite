use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{App, Form, Json, Model, RouteError, SchemaLocation, StatusCode, TestClient};

use crate::support::{TestResult, with_docs};

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct SignUp {
    username: String,
    #[model(password, min_length = 8)]
    password: String,
    #[model(password)]
    recovery: Option<String>,
}

async fn sign_up(Json(form): Json<SignUp>) -> String {
    format!(
        "{} {} {}",
        form.username,
        form.password.len(),
        form.recovery.is_some()
    )
}

async fn client() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new().post("/sign-up", sign_up)?;
    Ok(TestClient::start(with_docs(app)).await?)
}

#[tokio::test]
async fn a_password_field_is_read_as_any_string_with_its_constraints() -> TestResult {
    let client = client().await?;

    let accepted = client
        .post("/sign-up")
        .json(&json!({"username": "ada", "password": "correct horse", "recovery": "battery"}))
        .send()
        .await?;
    let too_short = client
        .post("/sign-up")
        .json(&json!({"username": "ada", "password": "short", "recovery": 7}))
        .send()
        .await?;

    assert_eq!(accepted.text()?, "ada 13 true");
    assert_eq!(too_short.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = too_short.json()?;
    let inputs: Vec<&Value> = body["detail"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|error| &error["input"])
        .collect();
    assert_eq!(inputs, [&json!("**********"), &json!("**********")]);
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn the_docs_mark_a_password_field_with_its_format() -> TestResult {
    let client = client().await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let properties = &document["components"]["schemas"]["SignUp"]["properties"];
    assert_eq!(
        properties["password"],
        json!({"type": "string", "format": "password", "minLength": 8, "title": "Password"})
    );
    assert_eq!(
        properties["recovery"],
        json!({"anyOf": [{"type": "string", "format": "password"}, {"type": "null"}], "title": "Recovery"})
    );
    assert_eq!(properties["username"].get("format"), None);
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Pin {
    #[model(password)]
    pin: i64,
}

#[test]
fn a_password_field_that_is_not_a_string_is_refused_when_the_route_is_added() {
    let added = App::new().post("/pin", |Form(form): Form<Pin>| async move {
        form.pin.to_string()
    });

    assert_eq!(
        added.err(),
        Some(RouteError::InvalidConstraint {
            path: "/pin".to_owned(),
            location: SchemaLocation::Body,
            reason: "`password` of `pin` applies only to strings".to_owned(),
        })
    );
}
