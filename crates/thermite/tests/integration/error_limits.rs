use std::collections::HashMap;
use std::error::Error;

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{
    App, Form, InputLimits, Json, Model, OAuth2PasswordRequestForm,
    OAuth2PasswordRequestFormStrict, Query, StatusCode, TestClient,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Page {
    page: i64,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Note {
    text: String,
}

fn app(limits: InputLimits) -> Result<App, Box<dyn Error>> {
    Ok(App::new()
        .input_limits(limits)
        .post("/numbers", |Json(numbers): Json<Vec<i64>>| async move {
            Json(json!(numbers.len()))
        })?
        .post(
            "/paged",
            |Query(page): Query<Page>, Json(numbers): Json<Vec<i64>>| async move {
                Json(json!([page.page, numbers.len()]))
            },
        )?
        .post("/notes", |Json(note): Json<Note>| async move {
            Json(json!(note.text))
        })?
        .post(
            "/tallies",
            |Json(tallies): Json<HashMap<String, i64>>| async move { Json(json!(tallies.len())) },
        )?
        .post("/count", |Json(count): Json<i64>| async move {
            Json(json!(count))
        })?
        .post(
            "/login",
            |Form(form): Form<OAuth2PasswordRequestForm>| async move { Json(json!(form.username)) },
        )?
        .post(
            "/strict",
            |Form(form): Form<OAuth2PasswordRequestFormStrict>| async move {
                Json(json!(form.username))
            },
        )?)
}

fn strings(count: usize) -> Value {
    Value::Array(vec![json!("x"); count])
}

fn detail(response: &thermite::TestResponse) -> Result<Vec<Value>, Box<dyn Error>> {
    let body: Value = response.json()?;
    Ok(serde_json::from_value(body["detail"].clone())?)
}

#[tokio::test]
async fn lists_100_errors_by_default_and_cuts_the_list_past_them() -> TestResult {
    let client = TestClient::start(app(InputLimits::default())?).await?;

    let at_limit = client.post("/numbers").json(&strings(100)).send().await?;
    let past_limit = client.post("/numbers").json(&strings(101)).send().await?;

    assert_eq!(at_limit.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(past_limit.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let at_limit = detail(&at_limit)?;
    let past_limit = detail(&past_limit)?;
    assert_eq!(at_limit.len(), 100);
    assert_eq!(past_limit, at_limit);
    assert_eq!(past_limit[99]["loc"], json!(["body", 99]));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn keeps_the_first_errors_in_fastapi_order_across_parameters_and_body() -> TestResult {
    let client = TestClient::start(app(InputLimits::default().with_error_limit(2))?).await?;

    let at_limit = client
        .post("/paged?page=x")
        .json(&json!([1, "x"]))
        .send()
        .await?;
    let past_limit = client
        .post("/paged?page=x")
        .json(&strings(3))
        .send()
        .await?;

    let locations = |errors: Vec<Value>| -> Vec<Value> {
        errors
            .into_iter()
            .map(|error| error["loc"].clone())
            .collect()
    };
    assert_eq!(
        locations(detail(&at_limit)?),
        [json!(["query", "page"]), json!(["body", 1])]
    );
    assert_eq!(
        locations(detail(&past_limit)?),
        [json!(["query", "page"]), json!(["body", 0])]
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_error_limit_of_0_still_answers_422_with_no_errors_listed() -> TestResult {
    let client = TestClient::start(app(InputLimits::default().with_error_limit(0))?).await?;

    let response = client.post("/numbers").json(&strings(3)).send().await?;
    let valid = client.post("/numbers").json(&json!([1, 2])).send().await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.json::<Value>()?, json!({"detail": []}));
    assert_eq!(valid.json::<Value>()?, json!(2));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn echoes_an_input_of_1_kib_whole_and_cuts_one_a_byte_longer() -> TestResult {
    let client = TestClient::start(app(InputLimits::default())?).await?;
    // 1022 characters and their quotes are 1024 bytes of JSON
    let fits = "a".repeat(1022);
    let past = "a".repeat(1023);

    let at_limit = client.post("/count").json(&json!(fits)).send().await?;
    let past_limit = client.post("/count").json(&json!(past)).send().await?;

    assert_eq!(detail(&at_limit)?[0]["input"], json!(fits));
    assert_eq!(detail(&past_limit)?[0]["input"], json!(fits));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn cuts_the_whole_body_a_missing_field_echoes() -> TestResult {
    let limits = InputLimits::default().with_error_input_size_limit(30);
    let client = TestClient::start(app(limits)?).await?;

    let response = client
        .post("/notes")
        .json(&json!({"first": "a", "second": "b".repeat(5000), "third": 3}))
        .send()
        .await?;

    let input = &detail(&response)?[0]["input"];
    assert_eq!(*input, json!({"first": "a", "second": "bbbbb"}));
    assert_eq!(input.to_string().len(), 30);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn never_echoes_the_password_or_client_secret_of_a_login_form() -> TestResult {
    let client = TestClient::start(app(InputLimits::default())?).await?;
    let form = [("password", "hunter2"), ("client_secret", "s3cret")];

    let login = client.post("/login").form(form).send().await?;
    let strict = client.post("/strict").form(form).send().await?;
    let repeated = client
        .post("/login")
        .form([
            ("username", "ada"),
            ("password", "hunter2"),
            ("password", "hunter3"),
        ])
        .send()
        .await?;

    let masked = json!({"password": "**********", "client_secret": "**********"});
    assert_eq!(
        detail(&login)?,
        [
            json!({"type": "missing", "loc": ["body", "username"], "msg": "Field required", "input": masked})
        ]
    );
    let strict = detail(&strict)?;
    assert_eq!(strict.len(), 2);
    assert!(strict.iter().all(|error| error["input"] == masked));
    assert_eq!(
        detail(&repeated)?,
        [json!({
            "type": "multiple_values",
            "loc": ["body", "password"],
            "msg": "Input should be a single value",
            "input": "**********"
        })]
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn gives_a_loc_of_1_kib_whole_and_cuts_the_key_of_one_a_byte_longer() -> TestResult {
    let client = TestClient::start(app(InputLimits::default())?).await?;
    // `["body",""]` takes 11 bytes, leaving 1013 for the key
    let fits = "k".repeat(1013);
    let past = "k".repeat(1014);

    let at_limit = client
        .post("/tallies")
        .json(&json!({ fits.as_str(): "x" }))
        .send()
        .await?;
    let past_limit = client
        .post("/tallies")
        .json(&json!({ past.as_str(): "x" }))
        .send()
        .await?;

    assert_eq!(detail(&at_limit)?[0]["loc"], json!(["body", fits]));
    assert_eq!(detail(&past_limit)?[0]["loc"], json!(["body", fits]));
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn cuts_a_loc_to_the_location_size_limit_set_for_the_app() -> TestResult {
    let limits = InputLimits::default().with_error_location_size_limit(16);
    let client = TestClient::start(app(limits)?).await?;

    let response = client
        .post("/tallies")
        .json(&json!({ "abcdefghij": "x" }))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(detail(&response)?[0]["loc"], json!(["body", "abcde"]));
    client.stop().await;
    Ok(())
}
