use std::collections::HashMap;

use http::StatusCode;
use serde_json::{Value, json};

use super::info::optional_entries;
use super::{ApiServer, OpenApi, OpenApiError, Tag};
use crate::description::{BodyPresence, Parameter, ResponseDescription};
use crate::http_error::HttpError;
use crate::router::{Operation, Router};
use crate::schema::{Components, JsonSchema, NameConflict, Schema, entries, title};
use crate::security::SecuritySchemeDescription;

const VALIDATION_ERROR: &str = "ValidationError";
const HTTP_VALIDATION_ERROR: &str = "HTTPValidationError";
const JSON: &str = "application/json";

pub(super) fn build<'docs>(
    openapi: &'docs OpenApi,
    router: &'docs Router,
) -> Result<Value, OpenApiError> {
    let operations: Vec<Operation<'_>> = router
        .operations()
        .into_iter()
        .filter(|operation| operation.docs.in_schema)
        .collect();
    let mut components = Components::default();
    let validation = if let Some(responses) = &openapi.validation_responses {
        // checked even when no route lists them, since the mistake is in the handler's output type
        for response in responses {
            if let Some(problem) = response.schema().and_then(Schema::problem) {
                return Err(OpenApiError::InvalidValidationResponse {
                    status: response.status(),
                    problem,
                });
            }
        }
        Validation::Replaced(responses)
    } else {
        if operations.iter().any(reads_input) {
            components.add_built_in(HTTP_VALIDATION_ERROR, http_validation_error());
            components.add_built_in(VALIDATION_ERROR, validation_error());
        }
        Validation::Core
    };
    let mut paths = Value::Object(JsonSchema::new());
    let mut security_schemes: Vec<&SecuritySchemeDescription> = Vec::new();
    let mut operation_ids: HashMap<String, &Operation<'_>> = HashMap::new();
    for operation in &operations {
        add_security_schemes(&mut security_schemes, operation)?;
        let described =
            describe(operation, &validation, &mut components).map_err(|NameConflict(name)| {
                OpenApiError::NameConflict {
                    name,
                    method: operation.method.clone(),
                    path: operation.path.to_owned(),
                }
            })?;
        if let Some(Value::String(id)) = described.get("operationId")
            && let Some(other) = operation_ids.insert(id.clone(), operation)
        {
            return Err(OpenApiError::DuplicateOperationId {
                operation_id: id.clone(),
                method: operation.method.clone(),
                path: operation.path.to_owned(),
                other_method: other.method.clone(),
                other_path: other.path.to_owned(),
            });
        }
        paths[operation.path][operation.method.as_str().to_lowercase()] = Value::Object(described);
    }
    let mut document = entries([("openapi", "3.1.0".into()), ("info", info(openapi))]);
    if !openapi.servers.is_empty() {
        let servers = openapi.servers.iter().map(ApiServer::to_json).collect();
        document.insert("servers".to_owned(), Value::Array(servers));
    }
    document.insert("paths".to_owned(), paths);
    let mut documented_components = JsonSchema::new();
    if !security_schemes.is_empty() {
        let security_schemes = security_schemes
            .into_iter()
            .map(|scheme| {
                let name = scheme.scheme_name().to_owned();
                (name, Value::Object(scheme.json_schema()))
            })
            .collect::<JsonSchema>();
        documented_components.insert("securitySchemes".to_owned(), security_schemes.into());
    }
    let schemas = components.into_json();
    if !schemas.is_empty() {
        documented_components.insert("schemas".to_owned(), schemas.into());
    }
    if !documented_components.is_empty() {
        document.insert("components".to_owned(), documented_components.into());
    }
    if !openapi.tags.is_empty() {
        let tags = openapi.tags.iter().map(Tag::to_json).collect();
        document.insert("tags".to_owned(), Value::Array(tags));
    }
    Ok(Value::Object(document))
}

// in a fixed key order, with only what the app gave
fn info(openapi: &OpenApi) -> Value {
    let mut info = entries([("title", openapi.title.clone().into())]);
    info.extend(optional_entries([
        ("summary", &openapi.summary),
        ("description", &openapi.description),
        ("termsOfService", &openapi.terms_of_service),
    ]));
    if let Some(contact) = &openapi.contact {
        info.insert("contact".to_owned(), contact.to_json());
    }
    if let Some(license) = &openapi.license {
        info.insert("license".to_owned(), license.to_json());
    }
    info.insert("version".to_owned(), openapi.version.clone().into());
    Value::Object(info)
}

// two different schemes under one name are refused rather than one replacing the other
fn add_security_schemes<'router>(
    known: &mut Vec<&'router SecuritySchemeDescription>,
    operation: &Operation<'router>,
) -> Result<(), OpenApiError> {
    for scheme in operation.security {
        match known
            .iter()
            .find(|known| known.scheme_name() == scheme.scheme_name())
        {
            Some(known) if *known == scheme => {}
            Some(_) => {
                return Err(OpenApiError::SecuritySchemeConflict {
                    name: scheme.scheme_name().to_owned(),
                    method: operation.method.clone(),
                    path: operation.path.to_owned(),
                });
            }
            None => known.push(scheme),
        }
    }
    Ok(())
}

// who answers the 422 of a route that reads input
enum Validation<'docs> {
    Core,
    Replaced(&'docs [ResponseDescription]),
}

fn reads_input(operation: &Operation<'_>) -> bool {
    !operation.parameters.is_empty() || operation.body.is_some()
}

// in a fixed key order
fn describe<'router>(
    operation: &Operation<'router>,
    validation: &Validation<'router>,
    components: &mut Components<'router>,
) -> Result<JsonSchema, NameConflict> {
    let mut described = JsonSchema::new();
    if !operation.tags.is_empty() {
        described.insert("tags".to_owned(), operation.tags.into());
    }
    let summary = operation
        .docs
        .summary
        .clone()
        .or_else(|| operation.name.map(title));
    if let Some(summary) = summary {
        described.insert("summary".to_owned(), summary.into());
    }
    if let Some(description) = &operation.docs.description {
        described.insert("description".to_owned(), description.clone().into());
    }
    let operation_id = operation
        .docs
        .operation_id
        .clone()
        .unwrap_or_else(|| operation_id(operation));
    described.insert("operationId".to_owned(), operation_id.into());
    // one requirement per scheme, which OpenAPI reads as alternatives
    if !operation.security.is_empty() {
        let security = operation
            .security
            .iter()
            .map(|scheme| {
                let scopes = if scheme.takes_scopes() {
                    operation.scopes
                } else {
                    &[]
                };
                json!({ scheme.scheme_name(): scopes })
            })
            .collect();
        described.insert("security".to_owned(), Value::Array(security));
    }
    let mut parameters: Vec<&Parameter> = operation.parameters.iter().collect();
    // stable, so parameters of one location keep the order the route reads them in
    parameters.sort_by_key(|parameter| parameter.location().rank());
    let parameters = parameters
        .into_iter()
        .map(|parameter| describe_parameter(parameter, components))
        .collect::<Result<Vec<_>, _>>()?;
    if !parameters.is_empty() {
        described.insert("parameters".to_owned(), Value::Array(parameters));
    }
    if let Some((body, encoding, presence)) = operation.body {
        let mut request_body = json!({
            "content": { encoding.media_type(body): { "schema": body.json_schema(components)? } }
        });
        // an optional body leaves `required` out rather than writing false
        if presence == BodyPresence::Required {
            request_body["required"] = true.into();
        }
        described.insert("requestBody".to_owned(), request_body);
    }
    described.insert(
        "responses".to_owned(),
        describe_responses(operation, validation, components)?,
    );
    if operation.docs.deprecated {
        described.insert("deprecated".to_owned(), true.into());
    }
    Ok(described)
}

// the responses of one status, in the order they were first declared
struct Documented<'router> {
    status: StatusCode,
    descriptions: Vec<&'router str>,
    // each with its media type, listed apart; a media type without a schema is listed empty
    schemas: Vec<(&'router str, Option<Value>)>,
}

// a route that declares no success still gets the default one, first
fn describe_responses<'router>(
    operation: &Operation<'router>,
    validation: &Validation<'router>,
    components: &mut Components<'router>,
) -> Result<Value, NameConflict> {
    let success = operation.docs.response_description();
    let mut documented = Vec::new();
    if !operation
        .responses
        .iter()
        .any(|response| response.status().as_u16() < 400)
    {
        documented.push(Documented {
            status: StatusCode::OK,
            descriptions: vec![success],
            schemas: vec![(JSON, Some(json!({})))],
        });
    }
    for response in operation.responses {
        merge_declared(&mut documented, response, success, components)?;
    }
    // the server's 413 and the router's 415 refuse a body, so only a route with one can be reached by them
    if operation.body.is_some() {
        merge(
            &mut documented,
            StatusCode::PAYLOAD_TOO_LARGE,
            "Content Too Large",
            Some((JSON, Some(http_error()?))),
        );
        merge(
            &mut documented,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported Media Type",
            Some((JSON, Some(http_error()?))),
        );
    }
    if operation.rate_limited {
        merge(
            &mut documented,
            StatusCode::TOO_MANY_REQUESTS,
            "Too Many Requests",
            Some((JSON, Some(http_error()?))),
        );
    }
    if reads_input(operation) {
        match validation {
            Validation::Core => merge(
                &mut documented,
                StatusCode::UNPROCESSABLE_ENTITY,
                "Validation Error",
                Some((JSON, Some(reference(HTTP_VALIDATION_ERROR)))),
            ),
            Validation::Replaced(responses) => {
                for response in *responses {
                    merge_declared(&mut documented, response, success, components)?;
                }
            }
        }
    }
    Ok(documented
        .into_iter()
        .map(|documented| {
            (
                documented.status.as_str().to_owned(),
                documented.into_json(),
            )
        })
        .collect::<JsonSchema>()
        .into())
}

fn merge_declared<'router>(
    documented: &mut Vec<Documented<'router>>,
    response: &'router ResponseDescription,
    success: &'router str,
    components: &mut Components<'router>,
) -> Result<(), NameConflict> {
    let schema = response
        .schema()
        .map(|schema| schema.json_schema(components).map(Value::Object))
        .transpose()?;
    // a body without a schema is listed only under a media type other than the JSON default
    let content = match schema {
        Some(schema) => Some((response.media_type(), Some(schema))),
        None if response.media_type() != JSON => Some((response.media_type(), None)),
        None => None,
    };
    merge(
        documented,
        response.status(),
        response.description(success),
        content,
    );
    Ok(())
}

// every description and body of a status is listed, so a declared 422 adds to the route's own rather than hiding it
fn merge<'router>(
    documented: &mut Vec<Documented<'router>>,
    status: StatusCode,
    description: &'router str,
    schema: Option<(&'router str, Option<Value>)>,
) {
    let known = documented.iter().position(|known| known.status == status);
    let index = known.unwrap_or_else(|| {
        documented.push(Documented {
            status,
            descriptions: Vec::new(),
            schemas: Vec::new(),
        });
        documented.len() - 1
    });
    let known = &mut documented[index];
    if !known.descriptions.contains(&description) {
        known.descriptions.push(description);
    }
    if let Some(schema) = schema
        && !known.schemas.contains(&schema)
    {
        known.schemas.push(schema);
    }
}

impl Documented<'_> {
    fn into_json(self) -> Value {
        let mut response = entries([("description", self.descriptions.join(" or ").into())]);
        let mut media_types: Vec<(&str, Vec<Value>)> = Vec::new();
        for (media_type, schema) in self.schemas {
            let index = media_types
                .iter()
                .position(|(known, _)| *known == media_type)
                .unwrap_or_else(|| {
                    media_types.push((media_type, Vec::new()));
                    media_types.len() - 1
                });
            media_types[index].1.extend(schema);
        }
        if !media_types.is_empty() {
            let content = media_types
                .into_iter()
                .map(|(media_type, schemas)| {
                    let listed = match <[Value; 1]>::try_from(schemas) {
                        Ok([schema]) => json!({ "schema": schema }),
                        Err(schemas) if schemas.is_empty() => json!({}),
                        Err(schemas) => json!({ "schema": { "anyOf": schemas } }),
                    };
                    (media_type.to_owned(), listed)
                })
                .collect::<JsonSchema>();
            response.insert("content".to_owned(), content.into());
        }
        Value::Object(response)
    }
}

fn describe_parameter<'router>(
    parameter: &'router Parameter,
    components: &mut Components<'router>,
) -> Result<Value, NameConflict> {
    let field = parameter.field();
    Ok(json!({
        "name": field.name(),
        "in": parameter.location().as_str(),
        "required": field.is_required(),
        "schema": field.json_schema(components)?
    }))
}

// the route's name, path and method joined into one word; a route without a name, such as a closure, goes by path and method
fn operation_id(operation: &Operation<'_>) -> String {
    let words = |text: &str| -> String {
        text.chars()
            .map(|character| {
                if character.is_alphanumeric() || character == '_' {
                    character
                } else {
                    '_'
                }
            })
            .collect()
    };
    let path = words(operation.path);
    let base = match operation.name {
        Some(name) => words(name) + &path,
        None => path.trim_start_matches('_').to_owned(),
    };
    let method = operation.method.as_str().to_lowercase();
    if base.is_empty() {
        method
    } else {
        format!("{base}_{method}")
    }
}

fn reference(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

// inline, so it adds nothing to the document's components
fn http_error() -> Result<Value, NameConflict> {
    HttpError::text_schema()
        .json_schema(&mut Components::default())
        .map(Value::Object)
}

// the shape of the 422 body, as the core writes it
fn http_validation_error() -> JsonSchema {
    entries([
        (
            "properties",
            json!({
                "detail": {
                    "items": reference(VALIDATION_ERROR),
                    "title": "Detail",
                    "type": "array"
                }
            }),
        ),
        ("title", HTTP_VALIDATION_ERROR.into()),
        ("type", "object".into()),
    ])
}

fn validation_error() -> JsonSchema {
    entries([
        (
            "properties",
            json!({
                "loc": {
                    "items": { "anyOf": [{ "type": "string" }, { "type": "integer" }] },
                    "title": "Location",
                    "type": "array"
                },
                "msg": { "title": "Message", "type": "string" },
                "type": { "title": "Error Type", "type": "string" },
                "input": { "title": "Input" },
                "ctx": { "title": "Context", "type": "object" }
            }),
        ),
        ("required", json!(["loc", "msg", "type"])),
        ("title", VALIDATION_ERROR.into()),
        ("type", "object".into()),
    ])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::Method;

    use super::*;
    use crate::arguments::Arguments;
    use crate::description::{OperationDocs, RouteDescription};
    use crate::handler::{Request, Response};
    use crate::openapi::{Contact, ExternalDocs, License};
    use crate::schema::SchemaProblem;
    use crate::schema::{Field, Schema};
    use crate::security::ApiKeyLocation;

    static DOCS: OperationDocs = OperationDocs {
        summary: None,
        description: None,
        response_description: None,
        operation_id: None,
        deprecated: false,
        in_schema: true,
    };

    fn operation(name: Option<&'static str>, path: &'static str) -> Operation<'static> {
        Operation {
            method: &Method::GET,
            path,
            name,
            tags: &[],
            docs: &DOCS,
            parameters: &[],
            body: None,
            responses: &[],
            security: &[],
            scopes: &[],
            rate_limited: false,
        }
    }

    #[test]
    fn names_operations_after_name_path_and_method() {
        assert_eq!(
            operation_id(&operation(Some("read_item"), "/items/{item_id}")),
            "read_item_items__item_id__get"
        );
        assert_eq!(operation_id(&operation(Some("root"), "/")), "root__get");
    }

    #[test]
    fn names_an_operation_without_a_name_by_path_and_method() {
        assert_eq!(
            operation_id(&operation(None, "/items/{item_id}")),
            "items__item_id__get"
        );
        assert_eq!(operation_id(&operation(None, "/")), "get");
    }

    #[test]
    fn an_empty_router_has_paths_but_no_components() {
        let document = build(&OpenApi::new(), &Router::new()).unwrap();

        assert_eq!(
            document,
            json!({
                "openapi": "3.1.0",
                "info": { "title": "Thermite", "version": "0.1.0" },
                "paths": {}
            })
        );
    }

    #[test]
    fn the_info_lists_only_what_the_app_gave_in_a_fixed_order() {
        let openapi = OpenApi::new()
            .version("0.0.1")
            .license(License::spdx("Apache 2.0", "Apache-2.0"))
            .contact(Contact::new().name("Deadpoolio"))
            .terms_of_service("http://example.com/terms/")
            .description("Does *awesome* stuff")
            .summary("Deadpool's favorite app")
            .title("ChimichangApp");

        let document = build(&openapi, &Router::new()).unwrap();

        assert_eq!(
            statuses(&document["info"]),
            [
                "title",
                "summary",
                "description",
                "termsOfService",
                "contact",
                "license",
                "version"
            ]
        );
        assert_eq!(document["info"]["contact"], json!({"name": "Deadpoolio"}));
    }

    #[test]
    fn lists_the_tags_last_in_the_order_added() {
        let openapi = OpenApi::new()
            .tag_metadata(Tag::new("users").description("Operations with users"))
            .tag_metadata(
                Tag::new("items").external_docs(ExternalDocs::new("https://example.com/")),
            );
        let routes = router([items().body(Schema::model("Item", []))]);

        let document = build(&openapi, &routes).unwrap();

        assert_eq!(
            statuses(&document),
            ["openapi", "info", "paths", "components", "tags"]
        );
        assert_eq!(
            document["tags"],
            json!([
                {"name": "users", "description": "Operations with users"},
                {"name": "items", "externalDocs": {"url": "https://example.com/"}}
            ])
        );
    }

    #[test]
    fn writes_the_route_docs_under_their_keys() {
        let description = items()
            .with_name("create_item")
            .with_tag("items")
            .with_summary("Create an item")
            .with_description("With all the information")
            .with_operation_id("createItem")
            .deprecated()
            .body(Schema::string());

        let document = document(description).unwrap();

        let operation = &document["paths"]["/items"]["post"];
        assert_eq!(
            statuses(operation),
            [
                "tags",
                "summary",
                "description",
                "operationId",
                "requestBody",
                "responses",
                "deprecated"
            ]
        );
        assert_eq!(operation["summary"], "Create an item");
        assert_eq!(operation["description"], "With all the information");
        assert_eq!(operation["operationId"], "createItem");
        assert_eq!(operation["deprecated"], true);
    }

    #[test]
    fn a_route_without_docs_settings_has_no_description_and_is_not_deprecated() {
        let document = document(items().with_name("create_item")).unwrap();

        let operation = &document["paths"]["/items"]["post"];
        assert_eq!(statuses(operation), ["summary", "operationId", "responses"]);
        assert_eq!(operation["summary"], "Create Item");
    }

    #[test]
    fn the_response_description_describes_the_route_success_only() {
        let description = items()
            .response(ResponseDescription::success(StatusCode::OK).with_schema(Schema::string()))
            .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
            .with_status(StatusCode::CREATED)
            .with_response_description("The new item");
        let without_success = items()
            .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
            .with_response_description("The items");

        let responses = responses(description);
        let defaulted = self::responses(without_success);

        assert_eq!(responses["201"]["description"], "The new item");
        assert_eq!(responses["404"]["description"], "Missing");
        assert_eq!(defaulted["200"]["description"], "The items");
    }

    #[test]
    fn a_route_excluded_from_the_schema_adds_nothing_to_it() {
        let hidden = items()
            .body(Schema::model("Secret", []))
            .security(SecuritySchemeDescription::http_bearer())
            .excluded_from_schema();
        let health = RouteDescription::new(Method::GET, "/health");

        let document = build(&OpenApi::new(), &router([hidden, health])).unwrap();

        assert_eq!(statuses(&document["paths"]), ["/health"]);
        assert!(document.get("components").is_none());
    }

    #[test]
    fn refuses_two_routes_with_one_operation_id() {
        let given = router([
            items().with_operation_id("create"),
            RouteDescription::new(Method::PUT, "/things").with_operation_id("create"),
        ]);
        // `/a-b` and `/a_b` make the same id, as no name tells them apart
        let made = router([
            RouteDescription::new(Method::GET, "/a-b"),
            RouteDescription::new(Method::GET, "/a_b"),
        ]);
        let apart = router([
            items().with_operation_id("create"),
            RouteDescription::new(Method::PUT, "/things"),
        ]);

        let error = build(&OpenApi::new(), &given).unwrap_err();

        assert_eq!(
            error,
            OpenApiError::DuplicateOperationId {
                operation_id: "create".to_owned(),
                method: Method::PUT,
                path: "/things".to_owned(),
                other_method: Method::POST,
                other_path: "/items".to_owned(),
            }
        );
        assert_eq!(
            error.to_string(),
            "the routes `POST /items` and `PUT /things` both have the operation id `create`; give one of them another operation id"
        );
        assert!(matches!(
            build(&OpenApi::new(), &made),
            Err(OpenApiError::DuplicateOperationId { operation_id, .. }) if operation_id == "a_b_get"
        ));
        assert!(build(&OpenApi::new(), &apart).is_ok());
    }

    fn items() -> RouteDescription {
        RouteDescription::new(Method::POST, "/items")
    }

    fn router(descriptions: impl IntoIterator<Item = RouteDescription>) -> Router {
        let mut router = Router::new();
        for description in descriptions {
            router
                .route(description, |_: Request, _: Arguments| async {
                    Response::default()
                })
                .unwrap();
        }
        router
    }

    fn document(description: RouteDescription) -> Result<Value, OpenApiError> {
        build(&OpenApi::new(), &router([description]))
    }

    fn responses(description: RouteDescription) -> Value {
        document(description).unwrap()["paths"]["/items"]["post"]["responses"].take()
    }

    // JSON objects compare equal in any key order, while the docs show them in this one
    fn statuses(responses: &Value) -> Vec<&str> {
        responses
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn json_content(schema: Value) -> Value {
        let media_type = entries([("schema", schema)]);
        Value::Object(entries([("application/json", Value::Object(media_type))]))
    }

    #[test]
    fn a_route_without_a_declared_success_gets_the_default_one_first() {
        let conflict = Schema::model("Conflict", [Field::new("detail", Schema::string())]);

        let responses = responses(
            items()
                .response(ResponseDescription::new(
                    StatusCode::NOT_FOUND,
                    "Item not found",
                ))
                .response(
                    ResponseDescription::new(StatusCode::CONFLICT, "Taken").with_schema(conflict),
                ),
        );

        assert_eq!(statuses(&responses), ["200", "404", "409"]);
        assert_eq!(
            responses,
            json!({
                "200": { "description": "Successful Response", "content": json_content(json!({})) },
                "404": { "description": "Item not found" },
                "409": { "description": "Taken", "content": json_content(reference("Conflict")) }
            })
        );
    }

    #[test]
    fn lists_the_bodies_of_one_status_under_each_media_type_in_the_order_declared() {
        let page = ResponseDescription::new(StatusCode::OK, "Successful Response")
            .with_schema(Schema::string())
            .with_media_type("text/html");
        let data = ResponseDescription::new(StatusCode::OK, "Data").with_schema(Schema::integer());
        let text = ResponseDescription::new(StatusCode::OK, "Text")
            .with_schema(Schema::boolean())
            .with_media_type("text/html");

        let responses = responses(items().response(page).response(data).response(text));

        let content = &responses["200"]["content"];
        assert_eq!(statuses(content), ["text/html", "application/json"]);
        assert_eq!(
            content,
            &json!({
                "text/html": {"schema": {"anyOf": [{"type": "string"}, {"type": "boolean"}]}},
                "application/json": {"schema": {"type": "integer"}}
            })
        );
    }

    #[test]
    fn lists_a_media_type_without_a_schema_empty() {
        let image =
            ResponseDescription::new(StatusCode::OK, "An image").with_media_type("image/png");
        let gone = ResponseDescription::new(StatusCode::GONE, "Gone");

        let responses = responses(items().response(image).response(gone));

        assert_eq!(
            responses,
            json!({
                "200": {"description": "An image", "content": {"image/png": {}}},
                "410": {"description": "Gone"}
            })
        );
    }

    #[test]
    fn leaves_required_out_of_an_optional_body() {
        let item = Schema::model("Item", [Field::new("name", Schema::string())]);

        let document = document(items().optional_body(item)).unwrap();

        assert_eq!(
            document["paths"]["/items"]["post"]["requestBody"],
            json!({ "content": { "application/json": { "schema": reference("Item") } } })
        );
    }

    #[test]
    fn documents_a_form_body_under_its_media_type() {
        let login = Schema::model("Login", [Field::new("name", Schema::string())]);

        let document = document(items().form_body(login)).unwrap();

        assert_eq!(
            document["paths"]["/items"]["post"]["requestBody"],
            json!({
                "content": {
                    "application/x-www-form-urlencoded": { "schema": reference("Login") }
                },
                "required": true
            })
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn documents_a_form_holding_a_set_of_files_as_multipart() {
        let upload = Schema::model("Upload", [Field::new("files", Schema::set(Schema::file()))]);

        let document = document(items().form_body(upload)).unwrap();

        assert_eq!(
            document["paths"]["/items"]["post"]["requestBody"]["content"],
            json!({ "multipart/form-data": { "schema": reference("Upload") } })
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn documents_a_form_holding_files_as_multipart() {
        let upload = Schema::model(
            "Upload",
            [
                Field::new("file", Schema::file()),
                Field::new("extra", Schema::array(Schema::file())),
            ],
        );

        let document = document(items().form_body(upload)).unwrap();

        assert_eq!(
            document["paths"]["/items"]["post"]["requestBody"]["content"],
            json!({ "multipart/form-data": { "schema": reference("Upload") } })
        );
        let properties = &document["components"]["schemas"]["Upload"]["properties"];
        assert_eq!(
            properties["file"],
            json!({"type": "string", "contentMediaType": "application/octet-stream", "title": "File"})
        );
        assert_eq!(
            properties["extra"]["items"],
            json!({"type": "string", "contentMediaType": "application/octet-stream"})
        );
    }

    #[cfg(feature = "rate-limit")]
    #[test]
    fn a_route_with_its_own_rate_limit_lists_its_429() {
        let limit = crate::RateLimit::builder(1, std::time::Duration::from_secs(1))
            .build()
            .unwrap();

        let limited = responses(items().with_rate_limit(limit));
        let unlimited = responses(items());

        assert_eq!(statuses(&limited), ["200", "429"]);
        assert_eq!(
            limited["429"],
            json!({
                "description": "Too Many Requests",
                "content": json_content(http_error().unwrap()),
            })
        );
        assert_eq!(statuses(&unlimited), ["200"]);
    }

    #[test]
    fn a_declared_success_replaces_the_default_and_validation_comes_last() {
        let responses = responses(
            items()
                .body(Schema::string())
                .response(
                    ResponseDescription::new(StatusCode::CREATED, "Created")
                        .with_schema(Schema::integer()),
                )
                .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing")),
        );

        assert_eq!(statuses(&responses), ["201", "404", "413", "415", "422"]);
        assert_eq!(
            responses["201"]["content"],
            json_content(json!({ "type": "integer" }))
        );
        assert_eq!(
            responses["422"]["content"],
            json_content(reference(HTTP_VALIDATION_ERROR))
        );
    }

    #[test]
    fn a_route_status_moves_the_listed_success_to_it() {
        let responses = responses(
            items()
                .response(
                    ResponseDescription::new(StatusCode::OK, "Successful Response")
                        .with_schema(Schema::integer()),
                )
                .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
                .with_status(StatusCode::CREATED),
        );

        assert_eq!(
            responses,
            json!({
                "201": { "description": "Successful Response", "content": json_content(json!({ "type": "integer" })) },
                "404": { "description": "Missing" }
            })
        );
        assert_eq!(statuses(&responses), ["201", "404"]);
    }

    #[test]
    fn a_route_status_without_a_listed_success_takes_the_place_of_the_default() {
        let created = responses(
            items()
                .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
                .with_status(StatusCode::CREATED),
        );
        let emptied = responses(items().with_status(StatusCode::NO_CONTENT));

        assert_eq!(statuses(&created), ["201", "404"]);
        assert_eq!(
            created["201"],
            json!({ "description": "Successful Response", "content": json_content(json!({})) })
        );
        assert_eq!(
            emptied,
            json!({ "204": { "description": "Successful Response" } })
        );
    }

    #[test]
    fn lists_each_description_and_body_a_status_can_carry_once() {
        let responses = responses(
            items()
                .body(Schema::string())
                .response(
                    ResponseDescription::new(StatusCode::UNPROCESSABLE_ENTITY, "Unprocessable")
                        .with_schema(Schema::string()),
                )
                .response(
                    ResponseDescription::new(StatusCode::BAD_REQUEST, "Bad header")
                        .with_schema(Schema::string()),
                )
                .response(
                    ResponseDescription::new(StatusCode::BAD_REQUEST, "Bad cookie")
                        .with_schema(Schema::integer()),
                )
                .response(
                    ResponseDescription::new(StatusCode::BAD_REQUEST, "Bad header")
                        .with_schema(Schema::string()),
                ),
        );

        assert_eq!(statuses(&responses), ["200", "422", "400", "413", "415"]);
        assert_eq!(
            responses["422"],
            json!({
                "description": "Unprocessable or Validation Error",
                "content": json_content(json!({
                    "anyOf": [{ "type": "string" }, reference(HTTP_VALIDATION_ERROR)]
                }))
            })
        );
        assert_eq!(
            responses["400"],
            json!({
                "description": "Bad header or Bad cookie",
                "content": json_content(json!({
                    "anyOf": [{ "type": "string" }, { "type": "integer" }]
                }))
            })
        );
    }

    #[test]
    fn a_dependency_declares_responses_of_the_route() {
        let responses = responses(
            items()
                .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
                .dependency(|dependency| {
                    dependency.response(ResponseDescription::new(
                        StatusCode::UNAUTHORIZED,
                        "Not authenticated",
                    ))
                }),
        );

        assert_eq!(statuses(&responses), ["200", "404", "401"]);
    }

    #[test]
    fn dependencies_declared_first_list_their_schemes_first_and_their_responses_last_in_order() {
        let first: [fn(RouteDescription) -> RouteDescription; 2] = [
            |dependency| {
                dependency
                    .security(SecuritySchemeDescription::api_key(
                        ApiKeyLocation::Header,
                        "x-key",
                    ))
                    .response(ResponseDescription::new(
                        StatusCode::UNAUTHORIZED,
                        "Unknown",
                    ))
            },
            |dependency| {
                dependency.response(ResponseDescription::new(StatusCode::FORBIDDEN, "Refused"))
            },
        ];
        let description = RouteDescription::new(Method::GET, "/users/me")
            .response(ResponseDescription::new(StatusCode::NOT_FOUND, "Missing"))
            .security(SecuritySchemeDescription::oauth2_password("token"))
            .dependencies_first(first);

        let document = build(&OpenApi::new(), &router([description])).unwrap();

        assert_eq!(
            security(&document, "get", "/users/me"),
            json!([{ "APIKeyHeader": [] }, { "OAuth2PasswordBearer": [] }])
        );
        assert_eq!(
            statuses(&document["paths"]["/users/me"]["get"]["responses"]),
            ["200", "404", "401", "403"]
        );
    }

    #[test]
    fn response_models_share_the_components_with_the_body() {
        let item = Schema::model("Item", [Field::new("name", Schema::string())]);
        let other_item = Schema::model("Item", [Field::new("name", Schema::integer())]);
        let shared = items().body(item.clone()).response(
            ResponseDescription::new(StatusCode::OK, "The item").with_schema(item.clone()),
        );
        let conflicting = items()
            .body(item)
            .response(ResponseDescription::new(StatusCode::OK, "The item").with_schema(other_item));

        let shared = document(shared).unwrap();

        assert_eq!(
            shared["paths"]["/items"]["post"]["responses"]["200"]["content"],
            json_content(reference("Item"))
        );
        assert_eq!(
            shared["components"]["schemas"]["Item"]["properties"]["name"]["type"],
            "string"
        );
        assert_eq!(
            document(conflicting).err(),
            Some(OpenApiError::NameConflict {
                name: "Item".to_owned(),
                method: Method::POST,
                path: "/items".to_owned()
            })
        );
    }

    #[test]
    fn only_a_route_with_a_body_can_be_too_large_or_of_another_media_type() {
        let with_body = responses(items().body(Schema::string()));
        let with_parameters = responses(items().parameter(Parameter::query("q", Schema::string())));

        assert_eq!(statuses(&with_body), ["200", "413", "415", "422"]);
        assert_eq!(
            with_body["413"],
            json!({
                "description": "Content Too Large",
                "content": json_content(json!({
                    "properties": { "detail": { "title": "Detail", "type": "string" } },
                    "required": ["detail"],
                    "type": "object"
                }))
            })
        );
        assert_eq!(
            with_body["415"]["description"],
            json!("Unsupported Media Type")
        );
        assert_eq!(with_body["415"]["content"], with_body["413"]["content"]);
        assert_eq!(statuses(&with_parameters), ["200", "422"]);
    }

    fn bad_request() -> ResponseDescription {
        ResponseDescription::new(StatusCode::BAD_REQUEST, "Bad Request").with_schema(Schema::model(
            "Problem",
            [Field::new("message", Schema::string())],
        ))
    }

    #[test]
    fn replaced_validation_responses_take_the_place_of_the_core_422() {
        let openapi = OpenApi::new().validation_responses([bad_request()]);
        let routes = router([
            items().parameter(Parameter::query("q", Schema::string())),
            RouteDescription::new(Method::GET, "/health"),
        ]);

        let document = build(&openapi, &routes).unwrap();

        assert_eq!(
            document["paths"]["/items"]["post"]["responses"],
            json!({
                "200": { "description": "Successful Response", "content": json_content(json!({})) },
                "400": { "description": "Bad Request", "content": json_content(reference("Problem")) }
            })
        );
        assert_eq!(
            statuses(&document["paths"]["/health"]["get"]["responses"]),
            ["200"]
        );
        assert_eq!(statuses(&document["components"]["schemas"]), ["Problem"]);
    }

    #[test]
    fn rejects_an_invalid_replaced_validation_response_without_naming_a_route() {
        let twice = Schema::object([
            Field::new("id", Schema::integer()),
            Field::new("id", Schema::integer()),
        ]);
        let openapi = OpenApi::new().validation_responses([ResponseDescription::new(
            StatusCode::BAD_REQUEST,
            "Bad Request",
        )
        .with_schema(twice)]);
        let with_input = router([items().body(Schema::string())]);
        let without_input = router([RouteDescription::new(Method::GET, "/health")]);
        let expected = OpenApiError::InvalidValidationResponse {
            status: StatusCode::BAD_REQUEST,
            problem: SchemaProblem::DuplicateField {
                name: "id".to_owned(),
            },
        };

        assert_eq!(build(&openapi, &with_input).err(), Some(expected.clone()));
        assert_eq!(
            build(&openapi, &without_input).err(),
            Some(expected.clone())
        );
        assert_eq!(
            expected.to_string(),
            "the response 400 that replaces the validation error has the field `id` more than once in one object"
        );
    }

    fn security(document: &Value, method: &str, path: &str) -> Value {
        document["paths"][path][method]["security"].clone()
    }

    #[test]
    fn lists_a_scheme_once_however_many_dependencies_read_it() {
        let token = || SecuritySchemeDescription::oauth2_password("token");
        let key = SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x-key");
        let user = RouteDescription::new(Method::GET, "/users/me")
            .dependency(|dependency| dependency.security(token()))
            .security(token())
            .security(key.clone());
        let health = RouteDescription::new(Method::GET, "/health").security(key);

        let document = build(&OpenApi::new(), &router([user, health])).unwrap();

        assert_eq!(
            security(&document, "get", "/users/me"),
            json!([{ "OAuth2PasswordBearer": [] }, { "APIKeyHeader": [] }])
        );
        assert_eq!(
            security(&document, "get", "/health"),
            json!([{ "APIKeyHeader": [] }])
        );
        let schemes: Vec<&String> = document["components"]["securitySchemes"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(schemes, ["OAuth2PasswordBearer", "APIKeyHeader"]);
        assert!(document["components"].get("schemas").is_none());
    }

    #[test]
    fn lists_the_route_scopes_beside_its_oauth2_and_open_id_connect_schemes_only() {
        let password = SecuritySchemeDescription::oauth2_password("token");
        let open_id = SecuritySchemeDescription::open_id_connect("url");
        let key = SecuritySchemeDescription::api_key(ApiKeyLocation::Header, "x-key");
        let items = RouteDescription::new(Method::GET, "/users/me/items")
            .security(password.clone())
            .security(open_id)
            .security(key)
            .with_scopes(["items", "me"]);
        let me = RouteDescription::new(Method::GET, "/users/me").security(password);

        let document = build(&OpenApi::new(), &router([items, me])).unwrap();

        assert_eq!(
            security(&document, "get", "/users/me/items"),
            json!([
                { "OAuth2PasswordBearer": ["items", "me"] },
                { "OpenIdConnect": ["items", "me"] },
                { "APIKeyHeader": [] }
            ])
        );
        assert_eq!(
            security(&document, "get", "/users/me"),
            json!([{ "OAuth2PasswordBearer": [] }])
        );
    }

    #[test]
    fn two_basic_schemes_differing_only_by_realm_are_listed_once() {
        let admin = RouteDescription::new(Method::GET, "/admin")
            .security(SecuritySchemeDescription::http_basic_with_realm("admin"))
            .security(SecuritySchemeDescription::http_basic());
        let users = RouteDescription::new(Method::GET, "/users")
            .security(SecuritySchemeDescription::http_basic_with_realm("users"));

        let document = build(&OpenApi::new(), &router([admin, users])).unwrap();

        assert_eq!(
            security(&document, "get", "/admin"),
            json!([{ "HTTPBasic": [] }])
        );
        assert_eq!(
            document["components"]["securitySchemes"],
            json!({ "HTTPBasic": { "type": "http", "scheme": "basic" } })
        );
    }

    // like header parameters, the names match case-insensitively, and the docs show the first as written
    #[test]
    fn api_keys_from_one_header_in_any_case_are_one_scheme() {
        let key = |name| SecuritySchemeDescription::api_key(ApiKeyLocation::Header, name);
        let routes = router([
            RouteDescription::new(Method::GET, "/upper").security(key("X-Key")),
            RouteDescription::new(Method::GET, "/lower").security(key("x-key")),
        ]);

        let document = build(&OpenApi::new(), &routes).unwrap();

        assert_eq!(
            document["components"]["securitySchemes"],
            json!({ "APIKeyHeader": { "type": "apiKey", "in": "header", "name": "X-Key" } })
        );
    }

    #[test]
    fn refuses_two_different_schemes_of_one_name() {
        let renamed = SecuritySchemeDescription::http_bearer().with_scheme_name("HTTPBasic");
        let routes = router([
            RouteDescription::new(Method::GET, "/basic")
                .security(SecuritySchemeDescription::http_basic()),
            RouteDescription::new(Method::GET, "/bearer").security(renamed.clone()),
        ]);
        let in_one_route = router([RouteDescription::new(Method::GET, "/both")
            .security(SecuritySchemeDescription::http_basic())
            .security(renamed)]);

        let expected = OpenApiError::SecuritySchemeConflict {
            name: "HTTPBasic".to_owned(),
            method: Method::GET,
            path: "/bearer".to_owned(),
        };
        assert_eq!(
            build(&OpenApi::new(), &routes).err(),
            Some(expected.clone())
        );
        assert_eq!(
            expected.to_string(),
            "the route `GET /bearer` uses a security scheme named `HTTPBasic`, but a different scheme has that name"
        );
        assert!(matches!(
            build(&OpenApi::new(), &in_one_route),
            Err(OpenApiError::SecuritySchemeConflict { .. })
        ));
    }
}
