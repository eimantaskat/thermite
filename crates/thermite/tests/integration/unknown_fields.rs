use std::future::{Future, ready};

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{
    App, Cookie, Dependency, Depends, Field, Form, Header, Json, Model, ParameterLocation, Path,
    Query, Schema, ServerError, StartupError, StatusCode, TestClient, ToSchema, UnknownFields,
};

use crate::support::TestResult;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Owner {
    name: String,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    price: f64,
    owner: Option<Owner>,
}

// serde takes any key here, so only validation can refuse one
#[derive(Deserialize)]
struct Lenient {
    name: String,
}

impl ToSchema for Lenient {
    fn schema() -> Schema {
        Schema::model("Lenient", [Field::new("name", Schema::string())])
            .unknown_fields(UnknownFields::Forbid)
    }
}

fn extra(location: &[&str], input: &Value) -> Value {
    json!({"type": "extra_forbidden", "loc": location, "msg": "Extra inputs are not permitted", "input": input})
}

async fn client() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new()
        .post("/items", |Json(item): Json<Item>| async move {
            item.owner
                .map_or(format!("{} {}", item.name, item.price), |owner| owner.name)
        })?
        .post(
            "/lenient",
            |Json(body): Json<Lenient>| async move { body.name },
        )?
        .post(
            "/form",
            |Form(owner): Form<Owner>| async move { owner.name },
        )?;
    Ok(TestClient::start(app).await?)
}

#[tokio::test]
async fn a_json_body_with_a_field_the_model_does_not_have_answers_422() -> TestResult {
    let client = client().await?;

    let unknown = client
        .post("/items")
        .json(&json!({"name": "anvil", "price": 3, "colour": "black"}))
        .send()
        .await?;
    let nested = client
        .post("/items")
        .json(&json!({"name": "anvil", "price": 3, "owner": {"name": "ada", "admin": true}}))
        .send()
        .await?;
    let known = client
        .post("/items")
        .json(&json!({"name": "anvil", "price": 3, "owner": {"name": "ada"}}))
        .send()
        .await?;

    assert_eq!(unknown.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        unknown.json::<Value>()?,
        json!({"detail": [extra(&["body", "colour"], &json!("black"))]})
    );
    assert_eq!(
        nested.json::<Value>()?,
        json!({"detail": [extra(&["body", "owner", "admin"], &json!(true))]})
    );
    assert_eq!(known.text()?, "ada");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reports_unknown_fields_after_the_errors_of_the_declared_ones() -> TestResult {
    let client = client().await?;

    let response = client
        .post("/items")
        .json(&json!({"colour": "black", "name": "anvil", "price": "free"}))
        .send()
        .await?;

    assert_eq!(
        response.json::<Value>()?["detail"],
        json!([
            {
                "type": "float_parsing",
                "loc": ["body", "price"],
                "msg": "Input should be a valid number, unable to parse string as a number",
                "input": "free"
            },
            extra(&["body", "colour"], &json!("black")),
        ])
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_an_unknown_field_even_where_serde_would_take_it() -> TestResult {
    let client = client().await?;

    let response = client
        .post("/lenient")
        .json(&json!({"name": "ada", "admin": true}))
        .send()
        .await?;

    assert_eq!(
        response.json::<Value>()?,
        json!({"detail": [extra(&["body", "admin"], &json!(true))]})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_form_with_a_field_the_model_does_not_have_answers_422() -> TestResult {
    let client = client().await?;

    let response = client
        .post("/form")
        .form([("name", "ada"), ("admin", "yes")])
        .send()
        .await?;

    assert_eq!(
        response.json::<Value>()?,
        json!({"detail": [extra(&["body", "admin"], &json!("yes"))]})
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn the_docs_list_a_model_forbidding_unknown_fields_with_additional_properties_false()
-> TestResult {
    let client = client().await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let schemas = &document["components"]["schemas"];
    assert_eq!(schemas["Item"]["additionalProperties"], false);
    assert_eq!(schemas["Owner"]["additionalProperties"], false);
    assert_eq!(schemas["Lenient"]["additionalProperties"], false);
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
}

#[derive(Clone)]
struct Searched;

impl Dependency for Searched {
    type Needs = Query<Search>;
    type Rejection = StatusCode;

    fn resolve(_: Query<Search>) -> impl Future<Output = Result<Self, StatusCode>> + Send {
        ready(Ok(Self))
    }
}

async fn refused(app: App) -> Result<(String, ParameterLocation, String), String> {
    let Some(ServerError::Startup(error)) = TestClient::start(app).await.err() else {
        return Err("the app started".to_owned());
    };
    match error.downcast_ref::<StartupError>() {
        Some(StartupError::UnknownFieldsInParameters {
            model,
            location,
            needed_by,
        }) => Ok(((*model).to_owned(), *location, needed_by.clone())),
        _ => Err(format!("another error: {error}")),
    }
}

#[tokio::test]
async fn the_app_refuses_to_start_when_such_a_model_is_read_as_parameters() -> TestResult {
    let query = App::new().get("/q", |Query(search): Query<Search>| async move { search.q })?;
    let header = App::new().get(
        "/h",
        |Header(search): Header<Search>| async move { search.q },
    )?;
    let cookie = App::new().get(
        "/c",
        |Cookie(search): Cookie<Search>| async move { search.q },
    )?;
    let path = App::new().get(
        "/p/{q}",
        |Path(search): Path<Search>| async move { search.q },
    )?;
    let in_dependency = App::new().get("/d", |_: Depends<Searched>| async { "found" })?;
    let search = std::any::type_name::<Search>().to_owned();

    assert_eq!(
        refused(query).await?,
        (
            search.clone(),
            ParameterLocation::Query,
            "GET /q".to_owned()
        )
    );
    assert_eq!(refused(header).await?.1, ParameterLocation::Header);
    assert_eq!(refused(cookie).await?.1, ParameterLocation::Cookie);
    assert_eq!(refused(path).await?.1, ParameterLocation::Path);
    assert_eq!(
        refused(in_dependency).await?,
        (search, ParameterLocation::Query, "GET /d".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn names_the_model_and_where_it_is_read_when_refusing_to_start() -> TestResult {
    let app = App::new().get("/q", |Query(search): Query<Search>| async move { search.q })?;

    let Some(ServerError::Startup(error)) = TestClient::start(app).await.err() else {
        return Err("the app started".into());
    };

    assert_eq!(
        error.to_string(),
        format!(
            "GET /q reads {} from the query parameters, but a model that forbids unknown fields can only be read from a body",
            std::any::type_name::<Search>()
        )
    );
    Ok(())
}
