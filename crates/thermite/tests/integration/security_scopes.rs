// dependencies are written here the way users write them, as async fns that may not await
#![allow(clippy::unused_async_trait_impl)]

use std::future::{Ready, ready};

use serde_json::{Value, json};
use thermite::http::HeaderValue;
use thermite::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use thermite::{
    App, Dependency, Depends, Handler as _, HttpError, Json, Router, SecurityScheme,
    SecurityScopes, ServerError, StartupError, StatusCode, TestClient, get, routes,
};
#[cfg(feature = "websocket")]
use thermite::{WebSocket, WebSocketHandler as _, websocket};

use crate::support::TestResult;
#[cfg(feature = "openapi")]
use crate::support::with_docs;

#[derive(SecurityScheme)]
#[security(
    oauth2_password,
    token_url = "token",
    scopes("me" = "Read information about the current user.", "items" = "Read items.")
)]
struct Token(String);

#[derive(SecurityScheme)]
#[security(api_key, header = "x-key")]
struct Key(String);

// the token lists the scopes it grants, as `granted:me,items`
#[derive(Clone)]
struct CurrentUser(String);

impl Dependency for CurrentUser {
    type Needs = (SecurityScopes, Token);
    type Rejection = HttpError;

    async fn resolve((scopes, Token(token)): (SecurityScopes, Token)) -> Result<Self, HttpError> {
        let granted: Vec<&str> = token
            .strip_prefix("granted:")
            .unwrap_or("")
            .split(',')
            .collect();
        if scopes
            .scopes()
            .iter()
            .any(|scope| !granted.contains(&scope.as_str()))
        {
            let challenge = format!("Bearer scope=\"{}\"", scopes.scope_string());
            let challenge = HeaderValue::try_from(challenge)
                .map_err(|_| HttpError::new(StatusCode::BAD_REQUEST, "bad scopes"))?;
            return Err(
                HttpError::new(StatusCode::UNAUTHORIZED, "Not enough permissions")
                    .with_header(WWW_AUTHENTICATE, challenge),
            );
        }
        Ok(Self(scopes.scope_string()))
    }
}

#[get("/users/me/items", scopes("items", "me"))]
async fn read_own_items(Depends(CurrentUser(scopes)): Depends<CurrentUser>) -> String {
    scopes
}

async fn read_me(Depends(CurrentUser(scopes)): Depends<CurrentUser>) -> String {
    scopes
}

#[get("/status")]
async fn read_status(Depends(CurrentUser(scopes)): Depends<CurrentUser>) -> String {
    format!("scopes: {scopes:?}")
}

#[get("/reports", scopes("reports", "admin"))]
async fn read_reports(scopes: SecurityScopes) -> Json<Value> {
    Json(json!(scopes.scopes()))
}

#[get("/guarded", dependencies(CurrentUser), scopes("items"))]
async fn read_guarded() -> &'static str {
    "guarded"
}

#[get("/both", scopes("items"))]
async fn read_both(Key(key): Key, Depends(CurrentUser(scopes)): Depends<CurrentUser>) -> String {
    format!("{key} {scopes}")
}

#[cfg(feature = "websocket")]
#[websocket("/chat", scopes("chat"))]
async fn chat(socket: WebSocket, scopes: SecurityScopes) {
    if let Ok(mut connection) = socket.accept().await {
        let _ = connection.send_text(scopes.scope_string()).await;
    }
}

#[cfg(feature = "websocket")]
async fn chat_by_method(socket: WebSocket, scopes: SecurityScopes) {
    chat(socket, scopes).await;
}

fn admin() -> Router {
    let reports = Router::new()
        .prefix("/inner")
        .scopes(["admin", "reports"])
        .routes(routes![read_reports]);
    Router::new()
        .prefix("/admin")
        .scopes(["root", "admin"])
        .include_router(reports)
}

fn app() -> Result<App, thermite::RouteError> {
    let app = App::new()
        .routes(routes![
            read_own_items,
            read_status,
            read_guarded,
            read_both
        ])?
        .get("/users/me", read_me.scopes(["me"]))?;
    #[cfg(feature = "websocket")]
    let app = app
        .routes(routes![chat])?
        .websocket("/chat/by-method", chat_by_method.scopes(["chat", "voice"]))?;
    app.include_router(admin())
}

async fn get_as(
    client: &TestClient,
    path: &str,
    token: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let response = client
        .get(path)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header("x-key", "k")
        .send()
        .await?;
    Ok(response.text()?.to_owned())
}

#[tokio::test]
async fn a_dependency_reads_the_scopes_its_route_requires() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let items = get_as(&client, "/users/me/items", "granted:me,items").await?;
    let me = get_as(&client, "/users/me", "granted:me").await?;
    let status = get_as(&client, "/status", "granted:").await?;
    let guarded = get_as(&client, "/guarded", "granted:items").await?;
    let reports = get_as(&client, "/admin/inner/reports", "").await?;
    client.stop().await;

    assert_eq!(items, "items me");
    assert_eq!(me, "me");
    assert_eq!(status, r#"scopes: """#);
    assert_eq!(guarded, "guarded");
    assert_eq!(reports, r#"["root","admin","reports"]"#);
    Ok(())
}

#[tokio::test]
async fn a_token_without_the_scopes_is_refused_with_them_in_the_challenge() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let refused = client
        .get("/users/me/items")
        .header(AUTHORIZATION, "Bearer granted:me")
        .send()
        .await?;
    let guarded = client
        .get("/guarded")
        .header(AUTHORIZATION, "Bearer granted:me")
        .send()
        .await?;
    client.stop().await;

    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.headers()[WWW_AUTHENTICATE],
        r#"Bearer scope="items me""#
    );
    assert_eq!(refused.text()?, r#"{"detail":"Not enough permissions"}"#);
    assert_eq!(guarded.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_websocket_handshake_reads_the_scopes_of_its_route() -> TestResult {
    let client = TestClient::start(app()?).await?;

    let mut attribute = client.websocket("/chat").connect().await?;
    let mut by_method = client.websocket("/chat/by-method").connect().await?;
    let from_attribute = attribute.receive_text().await?;
    let from_method = by_method.receive_text().await?;
    client.stop().await;

    assert_eq!(from_attribute, "chat");
    assert_eq!(from_method, "chat voice");
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn the_docs_list_the_scopes_beside_the_oauth2_scheme_only() -> TestResult {
    let client = TestClient::start(with_docs(app()?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    let security = |path: &str| document["paths"][path]["get"]["security"].to_string();
    assert_eq!(
        security("/users/me/items"),
        r#"[{"OAuth2PasswordBearer":["items","me"]}]"#
    );
    assert_eq!(
        security("/users/me"),
        r#"[{"OAuth2PasswordBearer":["me"]}]"#
    );
    assert_eq!(security("/status"), r#"[{"OAuth2PasswordBearer":[]}]"#);
    assert_eq!(
        security("/both"),
        r#"[{"APIKeyHeader":[]},{"OAuth2PasswordBearer":["items"]}]"#
    );
    assert_eq!(
        document["components"]["securitySchemes"]["OAuth2PasswordBearer"].to_string(),
        r#"{"type":"oauth2","flows":{"password":{"scopes":{"me":"Read information about the current user.","items":"Read items."},"tokenUrl":"token"}}}"#
    );
    Ok(())
}

#[tokio::test]
async fn the_app_refuses_to_start_when_nothing_checks_a_route_s_scopes() -> TestResult {
    async fn read_token(Token(token): Token) -> String {
        token
    }

    let refused = TestClient::start(
        App::new()
            .get("/checked", read_me.scopes(["me"]))?
            .include_router(Router::new().scopes(["admin"]).get("/token", read_token))?,
    )
    .await;

    let Some(ServerError::Startup(error)) = refused.err() else {
        return Err("the app started".into());
    };
    let Some(StartupError::UncheckedScopes { route, scopes }) =
        error.downcast_ref::<StartupError>()
    else {
        return Err(format!("another error: {error}").into());
    };
    assert_eq!(route, "GET /token");
    assert_eq!(scopes, &["admin"]);
    assert_eq!(
        error.to_string(),
        r#"GET /token requires the scopes ["admin"], but nothing it runs takes SecurityScopes to check them"#
    );
    Ok(())
}

#[test]
fn debug_output_shows_the_scopes() {
    let handler: fn() -> Ready<&'static str> = || ready("me");
    let handler = handler.scopes(["me"]);
    let router = Router::new().scopes(["admin"]);

    assert!(format!("{handler:?}").contains(r#"scopes: ["me"]"#));
    assert!(format!("{router:?}").contains(r#"scopes: ["admin"]"#));
}
