// ANCHOR: imports
use std::error::Error;

use serde::Serialize;
use thermite::{
    ApiServer, App, DocsPaths, Json, Model, RequestInfo, RouteError, Server, TrustedProxies, get,
    routes,
};
// ANCHOR_END: imports

// ANCHOR: app
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Message {
    message: String,
    root_path: String,
}

#[get("/app")]
async fn read_main(request: RequestInfo) -> Json<Message> {
    Json(Message {
        message: "Hello World".to_owned(),
        root_path: request.root_path().to_owned(),
    })
}
// ANCHOR_END: app

// ANCHOR: client
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct ForwardedClient {
    client: Option<String>,
    scheme: String,
    url: String,
}

#[get("/client")]
async fn read_client(request: RequestInfo) -> Json<ForwardedClient> {
    Json(ForwardedClient {
        client: request.client().map(|client| client.ip().to_string()),
        scheme: request.scheme().to_owned(),
        url: request.url(),
    })
}
// ANCHOR_END: client

// ANCHOR: servers
fn app() -> Result<App, RouteError> {
    App::new()
        .docs(DocsPaths::new().swagger_ui("/docs").redoc("/redoc"))
        .server(ApiServer::new("https://stag.example.com").description("Staging environment"))
        .server(ApiServer::new("https://prod.example.com").description("Production environment"))
        .routes(routes![read_main, read_client])
}
// ANCHOR_END: servers

// ANCHOR: main
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("0.0.0.0:8000")
        .await?
        .with_root_path("/api/v1")
        .with_trusted_proxies(TrustedProxies::new(["127.0.0.1", "10.0.0.0/8"])?)
        .with_keep_alive_timeout(None);
    server.serve(app()?).await?;
    Ok(())
}
// ANCHOR_END: main

// ANCHOR: test
#[cfg(test)]
mod tests {
    use thermite::{TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn the_docs_and_urls_carry_the_root_path() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?.with_root_path("/api/v1");

        let main = client.get("/app").send().await?;
        let docs = client.get("/docs").send().await?;
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            main.text()?,
            r#"{"message":"Hello World","root_path":"/api/v1"}"#
        );
        assert!(
            docs.headers()["content-security-policy"]
                .to_str()?
                .ends_with("connect-src 'self' https://stag.example.com https://prod.example.com")
        );
        assert!(
            docs.text()?
                .contains(r#"data-openapi-url="/api/v1/openapi.json""#)
        );
        assert_eq!(openapi["servers"][0]["url"], "/api/v1");
        assert_eq!(openapi["servers"][1]["url"], "https://stag.example.com");
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_trusted_proxy_names_the_client() -> Result<(), Box<dyn Error>> {
        let server = Server::bind("127.0.0.1:0")
            .await?
            .with_root_path("/api/v1")
            .with_trusted_proxies(TrustedProxies::new(["127.0.0.1"])?);
        let url = format!("http://{}/client", server.local_address()?);
        let serving = tokio::spawn(server.serve(app()?));

        let response = reqwest::Client::new()
            .get(url)
            .header("host", "example.com")
            .header("x-forwarded-for", "203.0.113.7")
            .header("x-forwarded-proto", "https")
            .send()
            .await?;

        assert_eq!(
            response.text().await?,
            r#"{"client":"203.0.113.7","scheme":"https","url":"https://example.com/api/v1/client"}"#
        );
        serving.abort();
        Ok(())
    }
}
// ANCHOR_END: test
