// the dependency is written as users write it, as an async fn that may not await
#![allow(clippy::unused_async_trait_impl)]

// ANCHOR: imports
use std::collections::HashMap;
use std::error::Error;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thermite::{
    App, Dependency, Depends, Json, Model, Path, ResponseParts, RouteError, Server, SetCookie,
    State, StatusCode, get, post, put, routes,
};
// ANCHOR_END: imports

// ANCHOR: cookies
#[derive(Serialize, Model)]
#[model(unknown_fields = "ignore")]
struct Message {
    message: String,
}

fn session_cookie(value: &str) -> SetCookie {
    SetCookie::new("fakesession", value)
}

#[post("/cookie")]
async fn create_cookie(response: ResponseParts) -> Result<Json<Message>, thermite::Error> {
    response.set_cookie(&session_cookie("fake-cookie-session-value"))?;
    response.set_cookie(
        &SetCookie::new("theme", "dark")
            .max_age(Duration::from_secs(3600))
            .http_only(false),
    )?;
    Ok(Json(Message {
        message: "Come to the dark side, we have cookies".to_owned(),
    }))
}

#[post("/logout")]
async fn log_out(response: ResponseParts) -> Result<Json<Message>, thermite::Error> {
    response.delete_cookie(&session_cookie(""))?;
    Ok(Json(Message {
        message: "Logged out".to_owned(),
    }))
}
// ANCHOR_END: cookies

// ANCHOR: headers
#[get("/headers-and-object")]
async fn get_headers(response: ResponseParts) -> Result<Json<Message>, thermite::Error> {
    response.insert_header("X-Cat-Dog", "alone in the world")?;
    Ok(Json(Message {
        message: "Hello World".to_owned(),
    }))
}
// ANCHOR_END: headers

// ANCHOR: dependency
#[derive(Clone)]
struct Visit;

impl Dependency for Visit {
    type Needs = ResponseParts;
    type Rejection = thermite::Error;

    async fn resolve(response: ResponseParts) -> Result<Self, thermite::Error> {
        response.insert_header("X-Visit", "counted")?;
        Ok(Self)
    }
}

#[get("/visit")]
async fn visit(_: Depends<Visit>) -> Json<Message> {
    Json(Message {
        message: "Welcome".to_owned(),
    })
}
// ANCHOR_END: dependency

// ANCHOR: status
struct Tasks(Mutex<HashMap<String, String>>);

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct TaskPath {
    task_id: String,
}

#[put("/get-or-create-task/{task_id}", status = 200)]
async fn get_or_create_task(
    Path(path): Path<TaskPath>,
    State(tasks): State<Tasks>,
    response: ResponseParts,
) -> Json<String> {
    let mut tasks = tasks.0.lock().unwrap_or_else(PoisonError::into_inner);
    let task = tasks.entry(path.task_id).or_insert_with(|| {
        response.set_status(StatusCode::CREATED);
        "This didn't exist before".to_owned()
    });
    Json(task.clone())
}
// ANCHOR_END: status

// ANCHOR: app
fn app() -> Result<App, RouteError> {
    let tasks = HashMap::from([("foo".to_owned(), "Listen to the Bars".to_owned())]);
    App::new().state(Tasks(Mutex::new(tasks))).routes(routes![
        create_cookie,
        log_out,
        get_headers,
        visit,
        get_or_create_task
    ])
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
    use thermite::TestClient;
    use thermite::http::header::SET_COOKIE;

    use super::*;

    #[tokio::test]
    async fn sets_a_cookie_beside_the_data() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client.post("/cookie").send().await?;

        assert_eq!(
            response.headers()[SET_COOKIE],
            "fakesession=fake-cookie-session-value; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        assert_eq!(
            response.text()?,
            r#"{"message":"Come to the dark side, we have cookies"}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn answers_201_only_for_a_task_it_made() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let found = client.put("/get-or-create-task/foo").send().await?;
        let made = client.put("/get-or-create-task/bar").send().await?;

        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.text()?, r#""Listen to the Bars""#);
        assert_eq!(made.status(), StatusCode::CREATED);
        assert_eq!(made.text()?, r#""This didn't exist before""#);
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use thermite::TestClient;
    use thermite::http::header::SET_COOKIE;

    use super::*;

    #[tokio::test]
    async fn sends_each_cookie_in_its_own_header() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let response = client.post("/cookie").send().await?;
        let logout = client.post("/logout").send().await?;

        let cookies: Vec<_> = response.headers().get_all(SET_COOKIE).iter().collect();
        assert_eq!(
            cookies,
            [
                "fakesession=fake-cookie-session-value; HttpOnly; Path=/; SameSite=lax; Secure",
                "theme=dark; Max-Age=3600; Path=/; SameSite=lax; Secure"
            ]
        );
        let deleted = logout.headers()[SET_COOKIE].to_str()?;
        assert!(
            deleted.starts_with(r#"fakesession=""; expires="#),
            "{deleted}"
        );
        assert!(
            deleted.ends_with(" GMT; HttpOnly; Max-Age=0; Path=/; SameSite=lax; Secure"),
            "{deleted}"
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn adds_the_headers_of_the_handler_and_its_dependencies() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let headers = client.get("/headers-and-object").send().await?;
        let visit = client.get("/visit").send().await?;

        assert_eq!(headers.headers()["x-cat-dog"], "alone in the world");
        assert_eq!(headers.text()?, r#"{"message":"Hello World"}"#);
        assert_eq!(visit.headers()["x-visit"], "counted");
        client.stop().await;
        Ok(())
    }
}
