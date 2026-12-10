use std::collections::HashMap;
use std::future::{Future, ready};

use serde::{Deserialize, Serialize};
use thermite::{
    App, Cookie, Dependency, Depends, Form, Header, Json, Model, Path, Query, RouteError,
    SchemaLocation, StatusCode, TestClient,
};

use crate::support::TestResult;

#[derive(Deserialize, Serialize, Model)]
struct Unchosen {
    name: String,
}

// only declared, since the route is refused before anything is read
#[allow(dead_code)]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Order {
    items: Vec<Unchosen>,
}

// only declared, since the route is refused before anything is read
#[allow(dead_code)]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Catalogue {
    by_name: HashMap<String, Unchosen>,
}

// only declared, since the route is refused before anything is read
#[allow(dead_code)]
#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Gift {
    wrapped: Option<Unchosen>,
}

// only declared, since the route is refused before anything is read
#[allow(dead_code)]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Shelf {
    slots: Vec<Option<Unchosen>>,
}

// only declared, since the route is refused before anything is read
#[allow(dead_code)]
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Tree {
    children: Vec<Tree>,
    leaf: Option<Unchosen>,
}

// the model, and where it is read, of the route a body or query refuses
fn refusal(added: Result<App, RouteError>) -> Result<(SchemaLocation, String), String> {
    match added {
        Ok(_) => Err("the route was added".to_owned()),
        Err(RouteError::UnknownFieldsNotChosen {
            location, model, ..
        }) => Ok((location, model.unwrap_or_default())),
        Err(error) => Err(format!("another error: {error}")),
    }
}

fn body_refusal(model: &str) -> (SchemaLocation, String) {
    (SchemaLocation::Body, model.to_owned())
}

#[tokio::test]
async fn a_model_only_sent_needs_no_choice_and_ignores_nothing_in_the_docs() -> TestResult {
    let app = crate::support::with_docs(App::new().get("/report", || async {
        Json(Unchosen {
            name: "anvil".to_owned(),
        })
    })?);
    let client = TestClient::start(app).await?;

    let response = client.get("/report").send().await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text()?, r#"{"name":"anvil"}"#);
    #[cfg(feature = "openapi")]
    {
        let document: serde_json::Value = client.get("/openapi.json").send().await?.json()?;
        let schema = &document["components"]["schemas"]["Unchosen"];
        assert_eq!(schema["type"], "object");
        assert!(schema.get("additionalProperties").is_none(), "{schema}");
    }
    client.stop().await;
    Ok(())
}

#[test]
fn a_body_reading_a_model_that_does_not_choose_is_refused() {
    let json = App::new().post(
        "/items",
        |Json(item): Json<Unchosen>| async move { item.name },
    );
    let optional = App::new().post("/items", |item: Option<Json<Unchosen>>| async move {
        item.is_some().to_string()
    });

    assert_eq!(refusal(json), Ok(body_refusal("Unchosen")));
    assert_eq!(refusal(optional), Ok(body_refusal("Unchosen")));
}

#[test]
fn a_model_that_does_not_choose_is_refused_at_any_depth_of_a_body() {
    let list = App::new().post("/orders", |_: Json<Order>| async { "ordered" });
    let map = App::new().post("/catalogues", |_: Json<Catalogue>| async { "listed" });
    let option = App::new().post("/gifts", |_: Json<Gift>| async { "wrapped" });
    let nullable = App::new().post("/shelves", |_: Json<Shelf>| async { "stocked" });
    let recursive = App::new().post("/trees", |_: Json<Tree>| async { "planted" });
    let top_level_list = App::new().post("/batches", |_: Json<Vec<Unchosen>>| async { "sent" });

    for added in [list, map, option, nullable, recursive, top_level_list] {
        assert_eq!(refusal(added), Ok(body_refusal("Unchosen")));
    }
}

#[test]
fn a_form_reading_a_model_that_does_not_choose_is_refused() {
    let form = App::new().post(
        "/login",
        |Form(form): Form<Unchosen>| async move { form.name },
    );

    assert_eq!(refusal(form), Ok(body_refusal("Unchosen")));
}

#[cfg(feature = "multipart")]
#[test]
fn a_multipart_form_reading_a_model_that_does_not_choose_is_refused() {
    // only declared, since the route is refused before anything is read
    #[allow(dead_code)]
    #[derive(Deserialize, Model)]
    struct Upload {
        title: String,
        file: thermite::UploadFile,
    }

    let form = App::new().post("/upload", |Form(upload): Form<Upload>| async move {
        upload.title
    });

    assert_eq!(refusal(form), Ok(body_refusal("Upload")));
}

#[derive(Clone)]
struct Searched;

impl Dependency for Searched {
    type Needs = Query<Unchosen>;
    type Rejection = StatusCode;

    fn resolve(_: Query<Unchosen>) -> impl Future<Output = Result<Self, StatusCode>> + Send {
        ready(Ok(Self))
    }
}

#[test]
fn a_query_reading_a_model_that_does_not_choose_is_refused_even_in_a_dependency() {
    let query = App::new().get("/items", |Query(search): Query<Unchosen>| async move {
        search.name
    });
    let in_dependency = App::new().get("/found", |_: Depends<Searched>| async { "found" });
    let query_location = SchemaLocation::Parameter(thermite::ParameterLocation::Query);

    assert_eq!(refusal(query), Ok((query_location, "Unchosen".to_owned())));
    assert_eq!(
        refusal(in_dependency),
        Ok((query_location, "Unchosen".to_owned()))
    );
}

#[test]
fn the_refusal_names_the_route_the_model_and_both_choices() -> TestResult {
    let Err(error) = App::new().post("/items", |_: Json<Order>| async { "ordered" }) else {
        return Err("the route was added".into());
    };

    assert_eq!(
        error.to_string(),
        "body of `/items` reads the model `Unchosen`, which must choose whether fields it \
         doesn't have are refused or ignored"
    );
    Ok(())
}

#[derive(Deserialize, Model)]
struct ItemPath {
    item_id: i64,
}

#[derive(Deserialize, Model)]
struct Agent {
    user_agent: String,
}

#[derive(Deserialize, Model)]
struct Session {
    session: String,
}

#[tokio::test]
async fn path_header_and_cookie_models_need_no_choice() -> TestResult {
    let app = App::new()
        .get(
            "/items/{item_id}",
            |Path(path): Path<ItemPath>| async move { path.item_id.to_string() },
        )?
        .get("/agent", |Header(agent): Header<Agent>| async move {
            agent.user_agent
        })?
        .get("/session", |Cookie(cookie): Cookie<Session>| async move {
            cookie.session
        })?;
    let client = TestClient::start(app).await?;

    let path = client.get("/items/7").send().await?;
    let header = client
        .get("/agent")
        .header("user-agent", "curl")
        .header("x-other", "kept out")
        .send()
        .await?;
    let cookie = client
        .get("/session")
        .header("cookie", "session=abc; theme=dark")
        .send()
        .await?;

    assert_eq!(path.text()?, "7");
    assert_eq!(header.text()?, "curl");
    assert_eq!(cookie.text()?, "abc");
    client.stop().await;
    Ok(())
}
