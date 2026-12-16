use std::time::Duration;

use serde::Deserialize;
use thermite::http::header::RETRY_AFTER;
use thermite::{
    App, Error, HttpError, Json, Model, RateLimit, RateLimitKey, RateLimited, RequestInfo, State,
    StatusCode, TestClient,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Login {
    name: String,
    password: String,
}

async fn login(
    State(failures): State<RateLimit>,
    Json(login): Json<Login>,
) -> Result<&'static str, HttpError> {
    let account = RateLimitKey::from(login.name.as_str());
    let attempt = failures.charge(&account)?;
    if login.password != "right" {
        return Err(HttpError::new(StatusCode::UNAUTHORIZED, "Wrong password"));
    }
    attempt.refund();
    Ok("welcome")
}

fn app(failures: RateLimit) -> Result<App, thermite::RouteError> {
    App::new()
        .state(failures)
        .post("/login", login)?
        .post(
            "/charge-any-error",
            |State(failures): State<RateLimit>| async move {
                failures.charge(&RateLimitKey::from("any"))?;
                Ok::<_, Error>("charged")
            },
        )?
        .post(
            "/charge-refusal",
            |State(failures): State<RateLimit>| async move {
                failures.charge(&RateLimitKey::from("refusal"))?;
                Ok::<_, RateLimited>("charged")
            },
        )
}

async fn attempts(
    client: &TestClient,
    passwords: &[&str],
) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    let mut statuses = Vec::new();
    for password in passwords {
        let body = format!(r#"{{"name":"ada","password":"{password}"}}"#);
        let response = client
            .post("/login")
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await?;
        statuses.push(response.status().as_u16());
    }
    Ok(statuses)
}

#[tokio::test(start_paused = true)]
async fn wrong_passwords_up_to_the_limit_are_counted_and_the_next_login_answers_429() -> TestResult
{
    let failures = RateLimit::builder(3, Duration::from_mins(15)).build()?;
    let client = TestClient::start(app(failures)?).await?;

    let at_limit = attempts(&client, &["wrong", "wrong", "wrong"]).await?;
    let past_limit = client
        .post("/login")
        .header("content-type", "application/json")
        .body(r#"{"name":"ada","password":"right"}"#)
        .send()
        .await?;

    assert_eq!(at_limit, [401, 401, 401]);
    assert_eq!(past_limit.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(past_limit.headers()[RETRY_AFTER], "300");
    assert_eq!(past_limit.text()?, r#"{"detail":"Too Many Requests"}"#);
    client.stop().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_right_password_is_not_counted() -> TestResult {
    let failures = RateLimit::builder(2, Duration::from_mins(15)).build()?;
    let client = TestClient::start(app(failures)?).await?;

    let answered = attempts(
        &client,
        &["wrong", "right", "right", "right", "wrong", "wrong"],
    )
    .await?;

    assert_eq!(answered, [401, 200, 200, 200, 401, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_locked_account_can_log_in_again_once_a_failure_is_earned_back() -> TestResult {
    let failures = RateLimit::builder(1, Duration::from_secs(60)).build()?;
    let client = TestClient::start(app(failures)?).await?;
    attempts(&client, &["wrong"]).await?;

    let locked = attempts(&client, &["right"]).await?;
    tokio::time::advance(Duration::from_secs(60)).await;
    let unlocked = attempts(&client, &["right"]).await?;

    assert_eq!(locked, [429]);
    assert_eq!(unlocked, [200]);
    client.stop().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_refusal_answers_429_through_any_error_and_on_its_own() -> TestResult {
    let failures = RateLimit::builder(1, Duration::from_secs(60)).build()?;
    let client = TestClient::start(app(failures)?).await?;

    let mut statuses = Vec::new();
    for path in [
        "/charge-any-error",
        "/charge-any-error",
        "/charge-refusal",
        "/charge-refusal",
    ] {
        let response = client.post(path).send().await?;
        statuses.push(response.status().as_u16());
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(response.headers()[RETRY_AFTER], "60");
        }
    }

    assert_eq!(statuses, [200, 429, 200, 429]);
    client.stop().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_full_limit_answers_a_new_account_503() -> TestResult {
    let failures = RateLimit::builder(1, Duration::from_secs(60))
        .max_clients(1)
        .build()?;
    let client = TestClient::start(app(failures)?).await?;

    let first = client.post("/charge-any-error").send().await?;
    let new_key = client.post("/charge-refusal").send().await?;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(new_key.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(new_key.headers()[RETRY_AFTER], "60");
    assert_eq!(new_key.text()?, r#"{"detail":"Service Unavailable"}"#);
    client.stop().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_exception_handler_for_http_error_shapes_a_handlers_refusal() -> TestResult {
    let failures = RateLimit::builder(1, Duration::from_secs(60)).build()?;
    let app = app(failures)?.exception_handler(|_: &RequestInfo, error: &HttpError| {
        (
            error.status(),
            format!("refused: {}", error.status().as_u16()),
        )
    });
    let client = TestClient::start(app).await?;
    client.post("/charge-refusal").send().await?;

    let refused = client.post("/charge-refusal").send().await?;

    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.text()?, "refused: 429");
    client.stop().await;
    Ok(())
}
