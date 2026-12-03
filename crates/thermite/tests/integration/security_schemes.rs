use serde_json::{Value, json};
use thermite::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use thermite::{
    App, Form, HttpAuthorizationCredentials, HttpBasicCredentials, Json, OAuth2PasswordRequestForm,
    OAuth2PasswordRequestFormStrict, RouteError, SecurityScheme, StatusCode, TestClient,
};

use crate::support::{TestResult, with_docs};

#[derive(SecurityScheme)]
#[security(http_basic, realm = "simple")]
struct Admin(HttpBasicCredentials);

#[derive(SecurityScheme)]
#[security(http_basic, realm = "a\nb", scheme_name = "Broken")]
struct BrokenRealm(HttpBasicCredentials);

#[derive(SecurityScheme)]
#[security(http_bearer, bearer_format = "JWT", description = "d")]
struct Bearer(HttpAuthorizationCredentials);

#[derive(SecurityScheme)]
#[security(
    oauth2_authorization_code,
    authorization_url = "authorize",
    token_url = "token",
    refresh_url = "refresh",
    scopes("me" = "Read me", "items" = "Read items")
)]
struct Code(String);

#[derive(SecurityScheme)]
#[security(oauth2_password, token_url = "token", refresh_url = "refresh", scopes("me" = "Read me"))]
struct Password(String);

#[derive(SecurityScheme)]
#[security(
    open_id_connect,
    open_id_connect_url = "https://example.com/.well-known/openid-configuration"
)]
struct OpenId(String);

async fn admin(Admin(credentials): Admin) -> String {
    credentials.username
}

async fn bearer(Bearer(credentials): Bearer) -> String {
    credentials.credentials
}

async fn code(Code(token): Code) -> String {
    token
}

async fn password(Password(token): Password) -> String {
    token
}

async fn open_id(OpenId(authorization): OpenId) -> String {
    authorization
}

async fn maybe_open_id(authorization: Option<OpenId>) -> String {
    format!(
        "{:?}",
        authorization.map(|OpenId(authorization)| authorization)
    )
}

async fn login(Form(form): Form<OAuth2PasswordRequestForm>) -> Json<Value> {
    Json(json!({
        "username": form.username,
        "password": form.password,
        "scopes": form.scopes,
        "grant": form.grant_type,
        "client_id": form.client_id,
        "client_secret": form.client_secret,
    }))
}

async fn strict_login(Form(form): Form<OAuth2PasswordRequestFormStrict>) -> Json<Value> {
    Json(json!({"grant": form.grant_type, "scopes": form.scopes}))
}

fn app() -> Result<App, RouteError> {
    App::new()
        .get("/basic", admin)?
        .get("/bearer", bearer)?
        .get("/code", code)?
        .get("/password", password)?
        .get("/oidc", open_id)?
        .get("/maybe/oidc", maybe_open_id)?
        .post("/login", login)?
        .post("/strict", strict_login)
}

async fn client() -> Result<TestClient, Box<dyn std::error::Error>> {
    Ok(TestClient::start(with_docs(app()?)).await?)
}

#[tokio::test]
async fn hands_each_new_scheme_its_credentials_as_fastapi_reads_them() -> TestResult {
    let client = client().await?;

    let code = client
        .get("/code")
        .header(AUTHORIZATION, "Bearer abc")
        .send()
        .await?;
    let open_id = client
        .get("/oidc")
        .header(AUTHORIZATION, "Whatever abc")
        .send()
        .await?;
    let maybe = client.get("/maybe/oidc").send().await?;
    let bearer = client
        .get("/bearer")
        .header(AUTHORIZATION, "Bearer jwt")
        .send()
        .await?;
    client.stop().await;

    assert_eq!(code.text()?, "abc");
    assert_eq!(open_id.text()?, "Whatever abc");
    assert_eq!(maybe.text()?, "None");
    assert_eq!(bearer.text()?, "jwt");
    Ok(())
}

#[tokio::test]
async fn answers_401_with_the_challenge_fastapi_sends() -> TestResult {
    let client = client().await?;

    let basic = client.get("/basic").send().await?;
    let undecodable = client
        .get("/basic")
        .header(AUTHORIZATION, "Basic !!")
        .send()
        .await?;
    let code = client
        .get("/code")
        .header(AUTHORIZATION, "Basic abc")
        .send()
        .await?;
    let open_id = client.get("/oidc").send().await?;
    client.stop().await;

    for (response, challenge) in [
        (basic, r#"Basic realm="simple""#),
        (undecodable, r#"Basic realm="simple""#),
        (code, "Bearer"),
        (open_id, "Bearer"),
    ] {
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[WWW_AUTHENTICATE], challenge);
        assert_eq!(response.text()?, r#"{"detail":"Not authenticated"}"#);
    }
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_the_new_schemes_as_fastapi_does() -> TestResult {
    let client = client().await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    // FastAPI 0.162 lists these, key for key and in this order
    let schemes = &document["components"]["securitySchemes"];
    assert_eq!(
        schemes["HTTPBasic"].to_string(),
        r#"{"type":"http","scheme":"basic"}"#
    );
    assert_eq!(
        schemes["HTTPBearer"].to_string(),
        r#"{"type":"http","description":"d","scheme":"bearer","bearerFormat":"JWT"}"#
    );
    assert_eq!(
        schemes["OAuth2AuthorizationCodeBearer"].to_string(),
        r#"{"type":"oauth2","flows":{"authorizationCode":{"refreshUrl":"refresh","scopes":{"me":"Read me","items":"Read items"},"authorizationUrl":"authorize","tokenUrl":"token"}}}"#
    );
    assert_eq!(
        schemes["OpenIdConnect"].to_string(),
        r#"{"type":"openIdConnect","openIdConnectUrl":"https://example.com/.well-known/openid-configuration"}"#
    );
    assert_eq!(
        schemes["OAuth2PasswordBearer"].to_string(),
        r#"{"type":"oauth2","flows":{"password":{"refreshUrl":"refresh","scopes":{"me":"Read me"},"tokenUrl":"token"}}}"#
    );
    assert_eq!(
        document["paths"]["/oidc"]["get"]["security"],
        json!([{ "OpenIdConnect": [] }])
    );
    Ok(())
}

#[tokio::test]
async fn a_realm_that_cannot_go_in_a_header_stops_the_route_being_added() {
    async fn broken(BrokenRealm(credentials): BrokenRealm) -> String {
        credentials.username
    }

    let error = App::new().get("/broken", broken).err();

    assert_eq!(
        error,
        Some(RouteError::InvalidRealm {
            path: "/broken".to_owned(),
            realm: "a\nb".to_owned()
        })
    );
}

#[tokio::test]
async fn reads_the_login_form_as_fastapi_does() -> TestResult {
    let client = client().await?;

    let login = client
        .post("/login")
        .form([
            ("username", "johndoe"),
            ("password", "secret"),
            ("scope", "me  items"),
            ("grant_type", "password"),
        ])
        .send()
        .await?;
    let other_grant = client
        .post("/login")
        .form([
            ("username", "johndoe"),
            ("password", "secret"),
            ("grant_type", "other"),
        ])
        .send()
        .await?;
    let strict = client
        .post("/strict")
        .form([("username", "johndoe"), ("password", "secret")])
        .send()
        .await?;
    let strict_with_grant = client
        .post("/strict")
        .form([
            ("username", "johndoe"),
            ("password", "secret"),
            ("grant_type", "password"),
        ])
        .send()
        .await?;
    client.stop().await;

    assert_eq!(
        login.text()?,
        r#"{"username":"johndoe","password":"secret","scopes":["me","items"],"grant":"password","client_id":null,"client_secret":null}"#
    );
    assert_eq!(other_grant.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        other_grant.text()?,
        r#"{"detail":[{"type":"string_pattern_mismatch","loc":["body","grant_type"],"msg":"String should match pattern '^password$'","input":"other","ctx":{"pattern":"^password$"}}]}"#
    );
    // unlike FastAPI, which reads the form as separate fields, the input is the whole form, its password masked
    assert_eq!(strict.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        strict.text()?,
        r#"{"detail":[{"type":"missing","loc":["body","grant_type"],"msg":"Field required","input":{"username":"johndoe","password":"**********"}}]}"#
    );
    assert_eq!(
        strict_with_grant.text()?,
        r#"{"grant":"password","scopes":[]}"#
    );
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_the_login_form_fields() -> TestResult {
    let client = client().await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;
    client.stop().await;

    let form = &document["components"]["schemas"]["OAuth2PasswordRequestForm"];
    assert_eq!(
        form["properties"]["grant_type"].to_string(),
        r#"{"anyOf":[{"pattern":"^password$","type":"string"},{"type":"null"}],"title":"Grant Type"}"#
    );
    assert_eq!(
        form["properties"]["password"].to_string(),
        r#"{"format":"password","title":"Password","type":"string"}"#
    );
    assert_eq!(
        form["properties"]["scope"].to_string(),
        r#"{"default":"","title":"Scope","type":"string"}"#
    );
    assert_eq!(form["required"], json!(["username", "password"]));
    let strict = &document["components"]["schemas"]["OAuth2PasswordRequestFormStrict"];
    assert_eq!(
        strict["properties"]["password"].to_string(),
        r#"{"format":"password","title":"Password","type":"string"}"#
    );
    assert_eq!(
        strict["required"],
        json!(["grant_type", "username", "password"])
    );
    assert_eq!(
        document["paths"]["/login"]["post"]["requestBody"]["content"]["application/x-www-form-urlencoded"]
            ["schema"],
        json!({"$ref": "#/components/schemas/OAuth2PasswordRequestForm"})
    );
    Ok(())
}
