#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::error::Error;

use full_app::{Settings, app};
use serde_json::{Value, json};
use thermite::http::header::{
    CONTENT_SECURITY_POLICY, HOST, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use thermite::{ServerError, StatusCode, TestClient, TestResponse};

type TestResult = Result<(), Box<dyn Error>>;

// ANCHOR: helpers
fn settings(overrides: &[(&str, &str)]) -> Settings {
    // sqlx gives each pool an in-memory database of its own, so each test starts from an empty one
    let mut variables = HashMap::from([
        ("DATABASE_URL", "sqlite::memory:"),
        ("ALLOWED_HOSTS", "testserver"),
    ]);
    variables.extend(overrides.iter().copied());
    Settings::from_lookup(|name| variables.get(name).map(|value| (*value).to_owned())).unwrap()
}

async fn start(overrides: &[(&str, &str)]) -> Result<TestClient, Box<dyn Error>> {
    Ok(TestClient::start(app(settings(overrides))?).await?)
}

async fn sign_up(client: &TestClient, email: &str) -> Result<Value, Box<dyn Error>> {
    let response = client
        .post("/users/signup")
        .json(&json!({"email": email, "password": "correct horse", "full_name": "Ada"}))
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK, "{:?}", response.text());
    Ok(response.json()?)
}

async fn log_in(client: &TestClient, email: &str) -> Result<String, Box<dyn Error>> {
    let response = client
        .post("/login/access-token")
        .form([("username", email), ("password", "correct horse")])
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::OK, "{:?}", response.text());
    let body: Value = response.json()?;
    assert_eq!(body["token_type"], "bearer");
    Ok(body["access_token"].as_str().unwrap().to_owned())
}

async fn user_with_token(client: &TestClient, email: &str) -> Result<String, Box<dyn Error>> {
    sign_up(client, email).await?;
    log_in(client, email).await
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

// ANCHOR_END: helpers

// ANCHOR: test
#[tokio::test]
async fn signs_up_logs_in_and_reads_the_current_user() -> TestResult {
    let client = start(&[]).await?;

    let created = sign_up(&client, "ada@example.com").await?;
    let token = log_in(&client, "ada@example.com").await?;
    let me = client
        .get("/users/me")
        .header("authorization", bearer(&token))
        .send()
        .await?;

    assert_eq!(
        created,
        json!({"id": 1, "email": "ada@example.com", "full_name": "Ada"})
    );
    assert_eq!(me.json::<Value>()?, created);
    client.stop().await;
    Ok(())
}

// ANCHOR_END: test

#[tokio::test]
async fn refuses_an_email_already_signed_up() -> TestResult {
    let client = start(&[]).await?;
    sign_up(&client, "ada@example.com").await?;

    let again = client
        .post("/users/signup")
        .json(&json!({"email": "ada@example.com", "password": "another one", "full_name": "A"}))
        .send()
        .await?;

    assert_eq!(again.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        again.text()?,
        r#"{"detail":"The user with this email already exists in the system"}"#
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_a_password_shorter_than_8_characters() -> TestResult {
    let client = start(&[]).await?;

    let response = client
        .post("/users/signup")
        .json(&json!({"email": "ada@example.com", "password": "short", "full_name": "Ada"}))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.text()?,
        r#"{"detail":[{"type":"string_too_short","loc":["body","password"],"msg":"String should have at least 8 characters","input":"short","ctx":{"min_length":8}}]}"#
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_a_wrong_password_and_an_unknown_email_alike() -> TestResult {
    let client = start(&[]).await?;
    sign_up(&client, "ada@example.com").await?;

    let wrong_password = client
        .post("/login/access-token")
        .form([
            ("username", "ada@example.com"),
            ("password", "battery staple"),
        ])
        .send()
        .await?;
    let unknown_email = client
        .post("/login/access-token")
        .form([
            ("username", "bob@example.com"),
            ("password", "correct horse"),
        ])
        .send()
        .await?;

    for response in [wrong_password, unknown_email] {
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.text()?,
            r#"{"detail":"Incorrect email or password"}"#
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_401_without_a_token_or_with_an_unknown_one() -> TestResult {
    let client = start(&[]).await?;

    let without = client.get("/users/me").send().await?;
    let unknown = client
        .get("/users/me")
        .header("authorization", bearer("made-up"))
        .send()
        .await?;

    assert_eq!(without.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(without.text()?, r#"{"detail":"Not authenticated"}"#);
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.headers()["www-authenticate"], "Bearer");
    assert_eq!(
        unknown.text()?,
        r#"{"detail":"Could not validate credentials"}"#
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_token_stops_working_once_logged_out() -> TestResult {
    let client = start(&[]).await?;
    let token = user_with_token(&client, "ada@example.com").await?;

    let logout = client
        .post("/logout")
        .header("authorization", bearer(&token))
        .send()
        .await?;
    let me = client
        .get("/users/me")
        .header("authorization", bearer(&token))
        .send()
        .await?;

    assert_eq!(logout.text()?, r#"{"message":"Logged out"}"#);
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    client.stop().await;
    Ok(())
}

async fn log_out(client: &TestClient, token: &str) -> Result<TestResponse, Box<dyn Error>> {
    Ok(client
        .post("/logout")
        .header("authorization", bearer(token))
        .send()
        .await?)
}

#[tokio::test]
async fn logging_out_a_token_that_ends_no_session_is_refused() -> TestResult {
    let client = start(&[]).await?;
    let token = user_with_token(&client, "ada@example.com").await?;

    let first = log_out(&client, &token).await?;
    let again = log_out(&client, &token).await?;
    let unknown = log_out(&client, "not-a-token").await?;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(again.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.headers()["www-authenticate"], "Bearer");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn an_email_is_one_account_whatever_its_case() -> TestResult {
    let client = start(&[]).await?;
    sign_up(&client, "Ada@Example.com").await?;

    let second = client
        .post("/users/signup")
        .json(&json!({"email": "ada@example.com", "password": "correct horse", "full_name": "Ada"}))
        .send()
        .await?;
    let token = log_in(&client, "ADA@EXAMPLE.COM").await?;

    assert_eq!(second.status(), StatusCode::BAD_REQUEST);
    assert_ne!(token, "");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_token_past_its_lifetime_is_refused() -> TestResult {
    let client = start(&[("TOKEN_LIFETIME_MINUTES", "0")]).await?;
    let token = user_with_token(&client, "ada@example.com").await?;

    let me = client
        .get("/users/me")
        .header("authorization", bearer(&token))
        .send()
        .await?;

    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn creates_reads_updates_and_deletes_an_item() -> TestResult {
    let client = start(&[]).await?;
    let authorization = bearer(&user_with_token(&client, "ada@example.com").await?);

    let created = client
        .post("/items")
        .header("authorization", &authorization)
        .json(&json!({"title": "Notebook"}))
        .send()
        .await?;
    let updated = client
        .put("/items/1")
        .header("authorization", &authorization)
        .json(&json!({"title": "Notebook", "description": "A5, dotted"}))
        .send()
        .await?;
    let read = client
        .get("/items/1")
        .header("authorization", &authorization)
        .send()
        .await?;
    let deleted = client
        .delete("/items/1")
        .header("authorization", &authorization)
        .send()
        .await?;
    let gone = client
        .get("/items/1")
        .header("authorization", &authorization)
        .send()
        .await?;

    assert_eq!(
        created.json::<Value>()?,
        json!({"id": 1, "owner_id": 1, "title": "Notebook", "description": null})
    );
    let expected =
        json!({"id": 1, "owner_id": 1, "title": "Notebook", "description": "A5, dotted"});
    assert_eq!(updated.json::<Value>()?, expected);
    assert_eq!(read.json::<Value>()?, expected);
    assert_eq!(
        deleted.text()?,
        r#"{"message":"Item deleted successfully"}"#
    );
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    assert_eq!(gone.text()?, r#"{"detail":"Item not found"}"#);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn lists_only_the_users_own_items_a_page_at_a_time() -> TestResult {
    let client = start(&[]).await?;
    let ada = bearer(&user_with_token(&client, "ada@example.com").await?);
    let bob = bearer(&user_with_token(&client, "bob@example.com").await?);
    for (authorization, title) in [
        (&ada, "first"),
        (&bob, "bob's"),
        (&ada, "second"),
        (&ada, "third"),
    ] {
        client
            .post("/items")
            .header("authorization", authorization)
            .json(&json!({"title": title}))
            .send()
            .await?;
    }

    let all = client
        .get("/items")
        .header("authorization", &ada)
        .send()
        .await?;
    let page = client
        .get("/items?skip=1&limit=1")
        .header("authorization", &ada)
        .send()
        .await?;

    let titles = |response: &thermite::TestResponse| -> Result<Vec<String>, Box<dyn Error>> {
        let items: Vec<Value> = response.json()?;
        Ok(items
            .iter()
            .map(|item| item["title"].as_str().unwrap().to_owned())
            .collect())
    };
    assert_eq!(titles(&all)?, ["first", "second", "third"]);
    assert_eq!(titles(&page)?, ["second"]);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_a_negative_skip_or_limit() -> TestResult {
    let client = start(&[]).await?;
    let authorization = bearer(&user_with_token(&client, "ada@example.com").await?);

    for query in ["skip=-1", "limit=-1"] {
        let response = client
            .get(format!("/items?{query}"))
            .header("authorization", &authorization)
            .send()
            .await?;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            response.json::<Value>()?["detail"][0]["type"],
            "greater_than_equal"
        );
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn another_users_item_answers_404_as_if_it_did_not_exist() -> TestResult {
    let client = start(&[]).await?;
    let ada = bearer(&user_with_token(&client, "ada@example.com").await?);
    let bob = bearer(&user_with_token(&client, "bob@example.com").await?);
    client
        .post("/items")
        .header("authorization", &ada)
        .json(&json!({"title": "Notebook"}))
        .send()
        .await?;

    let read = client
        .get("/items/1")
        .header("authorization", &bob)
        .send()
        .await?;
    let updated = client
        .put("/items/1")
        .header("authorization", &bob)
        .json(&json!({"title": "Mine now"}))
        .send()
        .await?;
    let deleted = client
        .delete("/items/1")
        .header("authorization", &bob)
        .send()
        .await?;
    let still_there = client
        .get("/items/1")
        .header("authorization", &ada)
        .send()
        .await?;

    for response in [read, updated, deleted] {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(still_there.json::<Value>()?["title"], "Notebook");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_health_check_answers_while_the_database_does() -> TestResult {
    let client = start(&[]).await?;

    let response = client.get("/utils/health-check").send().await?;

    assert_eq!(response.text()?, "true");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn does_not_start_when_the_database_cannot_be_opened() -> TestResult {
    let started = start(&[("DATABASE_URL", "sqlite:app.db?mode=nonsense")]).await;

    let Err(error) = started else {
        return Err("the app started".into());
    };
    let Some(ServerError::Startup(error)) = error.downcast_ref::<ServerError>() else {
        return Err(format!("not a startup error: {error}").into());
    };
    assert_eq!(
        error.to_string(),
        "the resource full_app::database::Database failed to start"
    );
    Ok(())
}

#[tokio::test]
async fn the_docs_list_every_route_with_its_security() -> TestResult {
    let client = start(&[("SERVE_DOCS", "true")]).await?;

    let schema: Value = client.get("/openapi.json").send().await?.json()?;

    let paths: Vec<&String> = schema["paths"].as_object().unwrap().keys().collect();
    assert_eq!(
        paths,
        [
            "/login/access-token",
            "/logout",
            "/users/signup",
            "/users/me",
            "/items",
            "/items/{id}",
            "/utils/health-check"
        ]
    );
    assert_eq!(
        schema["components"]["securitySchemes"]["OAuth2PasswordBearer"]["flows"]["password"]["tokenUrl"],
        "/login/access-token"
    );
    assert_eq!(
        schema["paths"]["/items"]["get"]["security"],
        json!([{"OAuth2PasswordBearer": []}])
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_only_the_hosts_it_is_told_to_serve() -> TestResult {
    let client = start(&[("ALLOWED_HOSTS", "api.example.com,*.internal")]).await?;

    let listed = client
        .get("/utils/health-check")
        .header(HOST, "api.example.com")
        .send()
        .await?;
    let subdomain = client
        .get("/utils/health-check")
        .header(HOST, "app.internal:8000")
        .send()
        .await?;
    let other = client
        .get("/utils/health-check")
        .header(HOST, "evil.example")
        .send()
        .await?;

    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(subdomain.status(), StatusCode::OK);
    assert_eq!(other.status(), StatusCode::BAD_REQUEST);
    assert_eq!(other.text()?, "Invalid host header");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn serves_no_docs_unless_asked_to() -> TestResult {
    let off = start(&[]).await?;
    let on = start(&[("SERVE_DOCS", "true")]).await?;

    for path in ["/openapi.json", "/docs", "/redoc"] {
        assert_eq!(
            off.get(path).send().await?.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
        assert_eq!(
            on.get(path).send().await?.status(),
            StatusCode::OK,
            "{path}"
        );
    }
    off.stop().await;
    on.stop().await;
    Ok(())
}

#[tokio::test]
async fn serves_localhost_and_127_0_0_1_by_default() -> TestResult {
    let settings = Settings::from_lookup(|name| {
        (name == "DATABASE_URL").then(|| "sqlite::memory:".to_owned())
    })?;
    let client = TestClient::start(app(settings)?).await?;

    for (host, status) in [
        ("localhost", StatusCode::OK),
        ("127.0.0.1:8000", StatusCode::OK),
        ("testserver", StatusCode::BAD_REQUEST),
        ("example.com", StatusCode::BAD_REQUEST),
    ] {
        let response = client
            .get("/utils/health-check")
            .header(HOST, host)
            .send()
            .await?;

        assert_eq!(response.status(), status, "{host}");
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn every_answer_carries_the_security_headers() -> TestResult {
    let client = start(&[]).await?;

    let found = client.get("/utils/health-check").send().await?;
    let unauthorized = client.get("/users/me").send().await?;
    let other_host = client
        .get("/utils/health-check")
        .header(HOST, "evil.example")
        .send()
        .await?;

    for response in [found, unauthorized, other_host] {
        assert_eq!(response.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(response.headers()[X_FRAME_OPTIONS], "DENY");
        assert_eq!(response.headers()[REFERRER_POLICY], "no-referrer");
        assert_eq!(
            response.headers()[CONTENT_SECURITY_POLICY],
            "default-src 'none'; base-uri 'none'; form-action 'none'"
        );
    }
    client.stop().await;
    Ok(())
}
