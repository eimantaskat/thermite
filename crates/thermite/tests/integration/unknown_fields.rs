use std::future::{Future, ready};

use serde::Deserialize;
use serde_json::{Value, json};
use thermite::{
    App, Cookie, Dependency, Depends, Field, Form, Header, Json, Model, ParameterLocation, Path,
    Query, Schema, SecurityScheme, ServerError, StartupError, StatusCode, TestClient, ToSchema,
    UnknownFields,
};

use crate::support::{TestResult, decoders_run, with_docs};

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
    Ok(TestClient::start(with_docs(app)).await?)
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
                "type": "float_type",
                "loc": ["body", "price"],
                "msg": "Input should be a valid number",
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

#[cfg(feature = "openapi")]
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
    type Needs = Header<Search>;
    type Rejection = StatusCode;

    fn resolve(_: Header<Search>) -> impl Future<Output = Result<Self, StatusCode>> + Send {
        ready(Ok(Self))
    }
}

async fn refused(app: App) -> Result<(String, ParameterLocation, String), String> {
    let Some(ServerError::Startup(error)) = TestClient::start(app).await.err() else {
        return Err("the app started".to_owned());
    };
    match error.downcast_ref::<StartupError>() {
        Some(StartupError::UnknownFieldsInHeadersOrCookies {
            model,
            location,
            needed_by,
        }) => Ok(((*model).to_owned(), *location, needed_by.clone())),
        _ => Err(format!("another error: {error}")),
    }
}

#[tokio::test]
async fn the_app_refuses_to_start_when_headers_or_cookies_are_read_into_a_forbidding_model()
-> TestResult {
    let header = App::new().get(
        "/h",
        |Header(search): Header<Search>| async move { search.q },
    )?;
    let cookie = App::new().get(
        "/c",
        |Cookie(search): Cookie<Search>| async move { search.q },
    )?;
    let in_dependency = App::new().get("/d", |_: Depends<Searched>| async { "found" })?;
    let search = std::any::type_name::<Search>().to_owned();

    assert_eq!(
        refused(header).await?,
        (
            search.clone(),
            ParameterLocation::Header,
            "GET /h".to_owned()
        )
    );
    assert_eq!(refused(cookie).await?.1, ParameterLocation::Cookie);
    assert_eq!(
        refused(in_dependency).await?,
        (search, ParameterLocation::Header, "GET /d".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn names_the_model_and_where_it_is_read_when_refusing_to_start() -> TestResult {
    let app = App::new().get(
        "/h",
        |Header(search): Header<Search>| async move { search.q },
    )?;

    let Some(ServerError::Startup(error)) = TestClient::start(app).await.err() else {
        return Err("the app started".into());
    };

    assert_eq!(
        error.to_string(),
        format!(
            "GET /h reads {} from the header parameters, which always ignore unknown fields, \
             but the model forbids them; give it #[model(unknown_fields = \"ignore\")]",
            std::any::type_name::<Search>()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_path_model_may_forbid_unknown_fields_since_every_path_parameter_is_declared()
-> TestResult {
    let app = App::new().get(
        "/p/{q}",
        |Path(search): Path<Search>| async move { search.q },
    )?;
    let client = TestClient::start(app).await?;

    assert_eq!(
        client.get("/p/anvil?other=1").send().await?.text()?,
        "anvil"
    );
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Filter {
    #[model(default = 10)]
    limit: i64,
    #[model(default)]
    tag: Vec<String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Page {
    page: Option<i64>,
}

#[derive(Clone)]
struct Paged;

impl Dependency for Paged {
    type Needs = Query<Page>;
    type Rejection = StatusCode;

    fn resolve(_: Query<Page>) -> impl Future<Output = Result<Self, StatusCode>> + Send {
        ready(Ok(Self))
    }
}

#[derive(SecurityScheme)]
#[security(api_key, query = "key")]
struct QueryKey(String);

async fn query_client() -> Result<TestClient, Box<dyn std::error::Error>> {
    let app = App::new()
        .get("/items", |Query(filter): Query<Filter>| async move {
            format!("{} {:?}", filter.limit, filter.tag)
        })?
        .post(
            "/items",
            |Query(filter): Query<Filter>, Json(owner): Json<Owner>| async move {
                format!("{} {}", filter.limit, owner.name)
            },
        )?
        .get(
            "/paged",
            |Query(filter): Query<Filter>, _: Depends<Paged>, QueryKey(key): QueryKey| async move {
                format!("{} {key}", filter.limit)
            },
        )?
        .get("/ignored", |Query(page): Query<Page>| async move {
            format!("{:?}", page.page)
        })?;
    Ok(TestClient::start(app).await?)
}

#[tokio::test]
async fn a_query_parameter_the_model_does_not_have_answers_422_as_fastapi_does() -> TestResult {
    let client = query_client().await?;

    let response = client
        .get("/items?limit=x&b=1&a=&b=2&tag=t&c")
        .send()
        .await?;
    let known = client.get("/items?limit=3&tag=a&tag=b").send().await?;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.json::<Value>()?["detail"],
        json!([
            {
                "type": "int_parsing",
                "loc": ["query", "limit"],
                "msg": "Input should be a valid integer, unable to parse string as an integer",
                "input": "x"
            },
            extra(&["query", "b"], &json!(["1", "2"])),
            extra(&["query", "a"], &json!("")),
            extra(&["query", "c"], &json!("")),
        ])
    );
    assert_eq!(known.text()?, r#"3 ["a", "b"]"#);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reports_unknown_query_parameters_before_the_body_as_fastapi_does() -> TestResult {
    let client = query_client().await?;

    let response = client
        .post("/items?limit=x&zz=1")
        .json(&json!({"nope": 1}))
        .send()
        .await?;

    assert_eq!(
        response.json::<Value>()?["detail"],
        json!([
            {
                "type": "int_parsing",
                "loc": ["query", "limit"],
                "msg": "Input should be a valid integer, unable to parse string as an integer",
                "input": "x"
            },
            extra(&["query", "zz"], &json!("1")),
            {"type": "missing", "loc": ["body", "name"], "msg": "Field required", "input": {"nope": 1}},
            extra(&["body", "nope"], &json!(1)),
        ])
    );
    client.stop().await;
    Ok(())
}

// FastAPI refuses `page` here too, as a query model takes the whole query
#[tokio::test]
async fn knows_the_query_parameters_of_dependencies_and_api_keys_on_the_route() -> TestResult {
    let client = query_client().await?;

    let known = client.get("/paged?page=2&limit=3&key=k").send().await?;
    let unknown = client.get("/paged?page=2&key=k&other=3").send().await?;

    assert_eq!(known.text()?, "3 k");
    assert_eq!(
        unknown.json::<Value>()?["detail"],
        json!([extra(&["query", "other"], &json!("3"))])
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_query_model_ignoring_unknown_fields_leaves_them_alone() -> TestResult {
    let client = query_client().await?;

    let response = client.get("/ignored?page=2&other=3").send().await?;

    assert_eq!(response.text()?, "Some(2)");
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Note {
    text: String,
}

#[tokio::test]
async fn a_body_model_ignoring_unknown_fields_drops_them() -> TestResult {
    let app = App::new()
        .post("/notes", |Json(note): Json<Note>| async move { note.text })?
        .post("/forms", |Form(note): Form<Note>| async move { note.text })?;
    let client = TestClient::start(with_docs(app)).await?;

    let json = client
        .post("/notes")
        .json(&json!({"text": "hi", "colour": "black"}))
        .send()
        .await?;
    let form = client
        .post("/forms")
        .form([("text", "hi"), ("colour", "black")])
        .send()
        .await?;
    assert_eq!(json.text()?, "hi");
    assert_eq!(form.text()?, "hi");
    #[cfg(feature = "openapi")]
    {
        let document: Value = client.get("/openapi.json").send().await?.json()?;
        assert_eq!(
            document["components"]["schemas"]["Note"].get("additionalProperties"),
            None
        );
    }
    client.stop().await;
    Ok(())
}

// an integer that notes whether serde read it from the body or from the `Value` validation made
struct ReadFrom(&'static str);

impl ToSchema for ReadFrom {
    fn schema() -> Schema {
        Schema::integer()
    }
}

impl<'de> Deserialize<'de> for ReadFrom {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let validated = std::any::type_name::<D>().contains("serde_json::value::Value");
        i64::deserialize(deserializer)?;
        Ok(Self(if validated { "validated" } else { "decoded" }))
    }
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Derived {
    value: ReadFrom,
}

// serde ignores unknown fields here, while the model forbids them
#[derive(Deserialize)]
struct ByHand {
    value: ReadFrom,
}

impl Model for ByHand {
    fn fields() -> Vec<Field> {
        vec![Field::new("value", ReadFrom::schema())]
    }

    fn unknown_fields() -> UnknownFields {
        UnknownFields::Forbid
    }
}

#[tokio::test]
async fn a_model_forbidding_unknown_fields_keeps_serde_s_fast_path() -> TestResult {
    let app = App::new()
        .post("/derived", |Json(body): Json<Derived>| async move {
            body.value.0
        })?
        .post("/by-hand", |Json(body): Json<ByHand>| async move {
            body.value.0
        })?;
    let client = TestClient::start(app).await?;
    let body = json!({"value": 1});

    let derived = client.post("/derived").json(&body).send().await?;
    let by_hand = client.post("/by-hand").json(&body).send().await?;
    let unknown = json!({"value": 1, "admin": true});
    let derived_unknown = client.post("/derived").json(&unknown).send().await?;
    let by_hand_unknown = client.post("/by-hand").json(&unknown).send().await?;

    let read = if decoders_run() {
        "decoded"
    } else {
        "validated"
    };
    assert_eq!(derived.text()?, read);
    assert_eq!(by_hand.text()?, read);
    for refused in [derived_unknown, by_hand_unknown] {
        assert_eq!(
            refused.json::<Value>()?,
            json!({"detail": [extra(&["body", "admin"], &json!(true))]})
        );
    }
    client.stop().await;
    Ok(())
}
