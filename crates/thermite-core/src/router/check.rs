use std::collections::HashSet;

use super::path::PathPattern;
use crate::decoder::Decoder;
#[cfg(feature = "openapi")]
use crate::description::ResponseDescription;
use crate::description::{
    Body, BodyEncoding, BodyPresence, Declarations, DescriptionParts, Parameter, ParameterLocation,
    RouteDescription,
};
use crate::response::allows_body;
use crate::route_error::{RouteError, SchemaLocation};
use crate::schema::Schema;
use crate::security::SecuritySchemeDescription;

// what a route reads from each request, in the order its errors are reported
#[derive(Debug, Default)]
pub(super) struct Inputs {
    pub(super) parameters: Vec<Parameter>,
    pub(super) body: Option<Schema>,
    pub(super) encoding: BodyEncoding,
    pub(super) body_presence: BodyPresence,
    // body errors follow the values of the group that declared the body
    pub(super) body_position: usize,
    // worked out once, so a route without a query parameter never reads the query
    pub(super) query: QueryUse,
    pub(super) unknown_query: Option<UnknownQuery>,
}

// how much of the query string a route reads
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum QueryUse {
    #[default]
    None,
    // only an API key, which its scheme finds by name later, so only the encoding is checked
    KeyOnly,
    Parameters,
}

// how a route refusing query parameters it doesn't declare tells them apart
#[derive(Debug)]
pub(super) struct UnknownQuery {
    // read from the query by a security scheme, though no parameter declares them
    pub(super) api_keys: Vec<String>,
    // their errors follow those of the parameters before this index
    pub(super) position: usize,
}

impl UnknownQuery {
    pub(super) fn knows(&self, parameters: &[Parameter], name: &str) -> bool {
        self.api_keys.iter().any(|key| key == name)
            || parameters.iter().any(|parameter| {
                parameter.location() == ParameterLocation::Query && parameter.field().name() == name
            })
    }
}

// what a route keeps of its description once it is checked
pub(super) struct Checked {
    pub(super) inputs: Inputs,
    #[cfg(feature = "openapi")]
    pub(super) responses: Vec<ResponseDescription>,
    #[cfg(feature = "openapi")]
    pub(super) security: Vec<SecuritySchemeDescription>,
    #[cfg(feature = "openapi")]
    pub(super) scopes: Vec<String>,
}

pub(super) fn check_description(
    description: RouteDescription,
    pattern: &PathPattern,
) -> Result<Checked, RouteError> {
    let path = description.path().to_owned();
    let DescriptionParts {
        declarations,
        responses,
        security,
        #[cfg(feature = "openapi")]
        scopes,
    } = description.into_parts();
    let mut inputs = Inputs::default();
    let forbids_unknown_query = forbids_unknown_query(&declarations);
    if let Some(model) = query_model_not_choosing(&declarations) {
        return Err(RouteError::UnknownFieldsNotChosen {
            path,
            location: SchemaLocation::Parameter(ParameterLocation::Query),
            model: Some(model.to_owned()),
        });
    }
    flatten(declarations, &path, &mut inputs)?;
    if forbids_unknown_query {
        inputs.unknown_query = Some(unknown_query(&inputs, &security));
    }
    inputs.query = if inputs.unknown_query.is_some()
        || inputs
            .parameters
            .iter()
            .any(|parameter| parameter.location() == ParameterLocation::Query)
    {
        QueryUse::Parameters
    } else if security
        .iter()
        .any(|scheme| scheme.query_api_key().is_some())
    {
        QueryUse::KeyOnly
    } else {
        QueryUse::None
    };
    for parameter in &inputs.parameters {
        check_parameter(parameter, pattern, &path)?;
    }
    if let Some(name) = pattern.parameter_names().find(|name| {
        !inputs.parameters.iter().any(|parameter| {
            parameter.location() == ParameterLocation::Path && parameter.field().name() == *name
        })
    }) {
        return Err(RouteError::UndeclaredPathParameter {
            path,
            name: name.to_owned(),
        });
    }
    if let Some(body) = &inputs.body {
        check_body(body, &mut inputs.encoding, &path)?;
    }
    for response in &responses {
        if let Some(schema) = response.schema() {
            if !allows_body(response.status()) {
                return Err(RouteError::BodyForBodilessStatus {
                    path,
                    status: response.status(),
                });
            }
            check_schema(schema, SchemaLocation::Response(response.status()), &path)?;
            if let Some(name) = schema.kept_missing_field() {
                return Err(RouteError::KeptMissingInResponse {
                    path,
                    status: response.status(),
                    name: name.to_owned(),
                });
            }
        }
    }
    if let Some(name) = security
        .iter()
        .find_map(SecuritySchemeDescription::invalid_header)
    {
        return Err(RouteError::InvalidApiKeyHeader {
            path,
            name: name.to_owned(),
        });
    }
    if let Some(realm) = security
        .iter()
        .find_map(SecuritySchemeDescription::invalid_realm)
    {
        return Err(RouteError::InvalidRealm {
            path,
            realm: realm.to_owned(),
        });
    }
    Ok(Checked {
        inputs,
        #[cfg(feature = "openapi")]
        responses,
        #[cfg(feature = "openapi")]
        security,
        #[cfg(feature = "openapi")]
        scopes,
    })
}

// a decoder that doesn't check the schema is dropped when the body needs more than it vouches for
fn check_body(body: &Schema, encoding: &mut BodyEncoding, path: &str) -> Result<(), RouteError> {
    check_schema(body, SchemaLocation::Body, path)?;
    if let Some(model) = body.not_choosing_unknown_fields() {
        return Err(RouteError::UnknownFieldsNotChosen {
            path: path.to_owned(),
            location: SchemaLocation::Body,
            model: model.clone(),
        });
    }
    if *encoding == BodyEncoding::Form {
        check_form_fields(body, path)?;
    } else if body.contains_file() {
        return Err(RouteError::FileInJsonBody {
            path: path.to_owned(),
        });
    } else if let BodyEncoding::Json(decoder) = encoding
        && !decoder.as_ref().is_some_and(Decoder::checks_schema)
        && body.needs_validation()
    {
        *decoder = None;
    }
    Ok(())
}

fn check_schema(schema: &Schema, location: SchemaLocation, path: &str) -> Result<(), RouteError> {
    match schema.problem() {
        Some(problem) => Err(problem.at(location, path)),
        None => Ok(()),
    }
}

fn query_model_not_choosing(declarations: &Declarations) -> Option<&str> {
    declarations
        .query_model_not_choosing
        .as_deref()
        .or_else(|| {
            declarations
                .dependencies
                .iter()
                .find_map(query_model_not_choosing)
        })
}

fn forbids_unknown_query(declarations: &Declarations) -> bool {
    declarations.unknown_query_parameters.forbids()
        || declarations.dependencies.iter().any(forbids_unknown_query)
}

// unknown ones follow the errors of the last query parameter, or come before the body's
fn unknown_query(inputs: &Inputs, security: &[SecuritySchemeDescription]) -> UnknownQuery {
    let last_query = inputs
        .parameters
        .iter()
        .rposition(|parameter| parameter.location() == ParameterLocation::Query);
    let position = match (last_query, &inputs.body) {
        (Some(last), _) => last + 1,
        (None, Some(_)) => inputs.body_position,
        (None, None) => inputs.parameters.len(),
    };
    UnknownQuery {
        api_keys: security
            .iter()
            .filter_map(SecuritySchemeDescription::query_api_key)
            .map(str::to_owned)
            .collect(),
        position,
    }
}

// a group's dependencies come before its own values, depth first
fn flatten(declarations: Declarations, path: &str, inputs: &mut Inputs) -> Result<(), RouteError> {
    let Declarations {
        mut parameters,
        body,
        dependencies,
        unknown_query_parameters: _,
        query_model_not_choosing: _,
    } = declarations;
    for dependency in dependencies {
        flatten(dependency, path, inputs)?;
    }
    parameters.sort_by_key(|parameter| parameter.location().rank());
    let mut own = HashSet::new();
    for parameter in parameters {
        let duplicate = || RouteError::DuplicateDeclaration {
            path: path.to_owned(),
            location: parameter.location(),
            name: parameter.field().name().to_owned(),
        };
        if !own.insert((parameter.location(), parameter.declared_name().to_owned())) {
            return Err(duplicate());
        }
        // a dependency shared by several others is declared once by each, and read once
        let earlier = inputs.parameters.iter().find(|earlier| {
            earlier.location() == parameter.location()
                && earlier.declared_name() == parameter.declared_name()
        });
        match earlier {
            Some(earlier) if earlier.declares_the_same_as(&parameter) => {}
            Some(_) => return Err(duplicate()),
            None => inputs.parameters.push(parameter),
        }
    }
    match (body, &inputs.body) {
        (Body::NotDeclared, _) => Ok(()),
        (Body::Declared(schema, encoding, presence), None) => {
            inputs.body = Some(schema);
            inputs.encoding = encoding;
            inputs.body_presence = presence;
            inputs.body_position = inputs.parameters.len();
            Ok(())
        }
        (Body::Declared(schema, encoding, presence), Some(earlier))
            if schema == *earlier && encoding.reads_like(&inputs.encoding) =>
        {
            if presence != inputs.body_presence {
                return Err(RouteError::BodyRequiredAndOptional {
                    path: path.to_owned(),
                });
            }
            // a decoded body can be taken only once, so a body read in two places is validated instead
            if let BodyEncoding::Json(_) = encoding {
                inputs.encoding = BodyEncoding::Json(None);
            }
            Ok(())
        }
        (Body::Declared(..), Some(_)) | (Body::DeclaredTwice, _) => {
            Err(RouteError::DuplicateBody {
                path: path.to_owned(),
            })
        }
    }
}

// a form value is text or a file, so a field can only be one of those or a list of them, and is never null
fn check_form_fields(body: &Schema, path: &str) -> Result<(), RouteError> {
    let Some(fields) = body.fields() else {
        return Err(RouteError::FormBodyNotObject {
            path: path.to_owned(),
        });
    };
    if let Some(field) = fields
        .iter()
        .find(|field| !field.schema().is_form_field() || field.keeps_missing())
    {
        return Err(RouteError::UnsupportedFormFieldType {
            path: path.to_owned(),
            name: field.name().to_owned(),
        });
    }
    #[cfg(not(feature = "multipart"))]
    if let Some(field) = fields.iter().find(|field| field.schema().takes_files()) {
        return Err(RouteError::FileNeedsMultipart {
            path: path.to_owned(),
            name: field.name().to_owned(),
        });
    }
    Ok(())
}

fn check_parameter(
    parameter: &Parameter,
    pattern: &PathPattern,
    path: &str,
) -> Result<(), RouteError> {
    let field = parameter.field();
    let name = field.name().to_owned();
    let path = path.to_owned();
    let supported = match parameter.location() {
        ParameterLocation::Path if !pattern.has_parameter(&name) => {
            return Err(RouteError::UnknownPathParameter { path, name });
        }
        ParameterLocation::Path if !field.is_required() => {
            return Err(RouteError::OptionalPathParameter { path, name });
        }
        ParameterLocation::Header if parameter.header_name().is_none() => {
            return Err(RouteError::InvalidHeaderName { path, name });
        }
        // text never holds null, so a missing value could not be told from one
        _ if field.keeps_missing() => false,
        // a cookie name holds one value, so a list could never validate
        ParameterLocation::Path | ParameterLocation::Cookie => field.schema().is_scalar(),
        ParameterLocation::Query | ParameterLocation::Header => {
            field.schema().is_scalar_or_list_of_scalars()
        }
    };
    if !supported {
        return Err(RouteError::UnsupportedParameterType {
            path,
            location: parameter.location(),
            name,
        });
    }
    if let Some(reason) = field.invalid_constraint() {
        return Err(RouteError::InvalidConstraint {
            path,
            location: SchemaLocation::Parameter(parameter.location()),
            reason,
        });
    }
    if field.invalid_default().is_some() {
        return Err(RouteError::InvalidDefault {
            path,
            location: SchemaLocation::Parameter(parameter.location()),
            name,
        });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use http::{Method, StatusCode};

    use super::*;
    use crate::description::ResponseDescription;
    use crate::schema::{Field, Schema, UnknownFields};

    fn flattened(description: &RouteDescription) -> Result<Inputs, RouteError> {
        check_description(
            description.clone(),
            &PathPattern::parse(description.path()).unwrap(),
        )
        .map(|checked| checked.inputs)
    }

    fn check(description: &RouteDescription) -> Result<(), RouteError> {
        flattened(description).map(|_| ())
    }

    fn items(path: &str) -> RouteDescription {
        RouteDescription::new(Method::GET, path)
    }

    struct Anything;

    impl crate::BodyDecoder for Anything {
        fn decode(&self, _: &[u8], _: &Schema) -> Option<Box<dyn std::any::Any + Send>> {
            Some(Box::new(()))
        }
    }

    fn keeps_decoder(body: Schema) -> bool {
        let description =
            RouteDescription::new(Method::POST, "/login").body_with_decoder(body, Anything);
        matches!(
            flattened(&description).unwrap().encoding,
            BodyEncoding::Json(Some(_))
        )
    }

    // serde refuses a repeated field of a struct, but skips an unknown key without looking for a repeat
    #[test]
    fn keeps_the_decoder_only_when_it_refuses_unknown_fields_too() {
        let login = |unknown_fields| {
            let schema = Schema::object([Field::new("name", Schema::string())])
                .unknown_fields(unknown_fields);
            keeps_decoder(Schema::array(schema))
        };

        assert!(login(UnknownFields::DecoderForbids));
        assert!(!login(UnknownFields::Ignore));
        assert!(!login(UnknownFields::Forbid));
    }

    #[test]
    fn refuses_a_body_holding_an_object_that_does_not_choose_at_any_depth() {
        let unchosen = Schema::model("Unchosen", [Field::new("name", Schema::string())])
            .unknown_fields(UnknownFields::NotChosen);
        let unnamed = Schema::object([]).unknown_fields(UnknownFields::NotChosen);
        let inside = |schema: Schema| {
            Schema::model("Order", [Field::new("item", schema)])
                .unknown_fields(UnknownFields::Forbid)
        };
        let refused = |body: Schema| match check(
            &RouteDescription::new(Method::POST, "/orders").body(body),
        ) {
            Err(RouteError::UnknownFieldsNotChosen {
                location: SchemaLocation::Body,
                model,
                ..
            }) => Some(model.unwrap_or_else(|| "unnamed".to_owned())),
            _ => None,
        };

        for body in [
            unchosen.clone(),
            inside(unchosen.clone()),
            Schema::array(unchosen.clone()),
            Schema::set(unchosen.clone()),
            Schema::map(unchosen.clone()),
            Schema::nullable(unchosen.clone()),
            inside(Schema::nullable(Schema::array(unchosen.clone()))),
        ] {
            assert_eq!(refused(body).as_deref(), Some("Unchosen"));
        }
        assert_eq!(refused(unnamed).as_deref(), Some("unnamed"));
        assert_eq!(refused(inside(Schema::reference("Order"))), None);
        assert_eq!(refused(inside(Schema::string())), None);
        assert!(
            check(
                &RouteDescription::new(Method::POST, "/form").form_body(inside(unchosen.clone()))
            )
            .is_err()
        );
        assert!(
            check(&items("/report").response(
                ResponseDescription::new(StatusCode::OK, "The report").with_schema(unchosen)
            ))
            .is_ok()
        );
    }

    #[test]
    fn a_query_model_refuses_or_drops_unknown_parameters_or_is_refused_when_it_does_not_choose() {
        let route = |unknown_fields| {
            items("/items")
                .parameter(Parameter::query("q", Schema::string()))
                .query_model("Search", unknown_fields)
        };
        let forbids = |unknown_fields| {
            flattened(&route(unknown_fields))
                .unwrap()
                .unknown_query
                .is_some()
        };

        assert!(forbids(UnknownFields::Forbid));
        assert!(forbids(UnknownFields::DecoderForbids));
        assert!(!forbids(UnknownFields::Ignore));
        assert_eq!(
            check(&route(UnknownFields::NotChosen)),
            Err(RouteError::UnknownFieldsNotChosen {
                path: "/items".to_owned(),
                location: SchemaLocation::Parameter(ParameterLocation::Query),
                model: Some("Search".to_owned()),
            })
        );
        assert!(matches!(
            check(&items("/items").dependency(|dependency| {
                dependency.query_model("Search", UnknownFields::NotChosen)
            })),
            Err(RouteError::UnknownFieldsNotChosen { .. })
        ));
    }

    // serde's maps and `Value` take the last of a repeated key
    #[test]
    fn drops_the_decoder_for_a_map_or_any_value_anywhere() {
        let within = |schema: Schema| {
            Schema::object([Field::new("inner", Schema::array(schema))])
                .unknown_fields(UnknownFields::DecoderForbids)
        };

        assert!(keeps_decoder(within(Schema::integer())));
        assert!(!keeps_decoder(within(Schema::map(Schema::integer()))));
        assert!(!keeps_decoder(within(Schema::any())));
        assert!(!keeps_decoder(Schema::any()));
    }

    #[test]
    fn accepts_scalars_everywhere_and_lists_in_the_query_and_headers() {
        let description = items("/items/{item_id}")
            .parameter(Parameter::path("item_id", Schema::integer()))
            .parameter(Parameter::query("item_id", Schema::string()))
            .parameter(Parameter::query("tag", Schema::array(Schema::string())).optional())
            .parameter(Parameter::header("X-Tag", Schema::array(Schema::string())))
            .parameter(Parameter::cookie("session", Schema::string()))
            .body(Schema::object([
                Field::new("a", Schema::object([Field::new("a", Schema::string())])),
                Field::new("b", Schema::string()),
            ]));

        assert_eq!(check(&description), Ok(()));
    }

    #[test]
    fn orders_dependencies_first_then_each_group_by_location() {
        let description = items("/items/{id}")
            .parameter(Parameter::query("q", Schema::string()))
            .parameter(Parameter::path("id", Schema::integer()))
            .dependency(|dependency| {
                dependency
                    .parameter(Parameter::header("x-key", Schema::string()))
                    .dependency(|inner| {
                        inner.parameter(Parameter::cookie("session", Schema::string()))
                    })
                    .parameter(Parameter::query("limit", Schema::integer()))
            });

        let names = flattened(&description)
            .unwrap()
            .parameters
            .iter()
            .map(|parameter| parameter.field().name().to_owned())
            .collect::<Vec<_>>();

        assert_eq!(names, ["session", "limit", "x-key", "id", "q"]);
    }

    #[test]
    fn a_dependency_s_scopes_become_the_route_s() {
        let description = RouteDescription::new(Method::GET, "/items")
            .with_scopes(["me"])
            .dependency(|dependency| dependency.with_scopes(["items", "me"]))
            .dependencies_first([|dependency: RouteDescription| dependency.with_scopes(["admin"])]);

        assert_eq!(description.scopes(), ["admin", "me", "items"]);
    }

    #[test]
    fn scopes_are_kept_once_with_those_added_first_ahead() {
        let description = RouteDescription::new(Method::GET, "/items")
            .with_scopes(["items", "me", "items"])
            .with_scopes_first(["admin", "me"])
            .with_scopes(["write"]);

        assert_eq!(description.scopes(), ["admin", "me", "items", "write"]);
    }

    #[test]
    fn dependencies_declared_first_come_in_order_before_the_groups_declared_so_far() {
        let first: [fn(RouteDescription) -> RouteDescription; 2] = [
            |dependency| dependency.parameter(Parameter::query("token", Schema::string())),
            |dependency| dependency.parameter(Parameter::query("key", Schema::string())),
        ];
        let description = items("/items")
            .dependency(|dependency| {
                dependency.parameter(Parameter::query("limit", Schema::integer()))
            })
            .dependencies_first(first);

        let names = flattened(&description)
            .unwrap()
            .parameters
            .iter()
            .map(|parameter| parameter.field().name().to_owned())
            .collect::<Vec<_>>();

        assert_eq!(names, ["token", "key", "limit"]);
    }

    #[test]
    fn reads_a_value_declared_the_same_way_by_several_groups_once() {
        let paging = |dependency: RouteDescription| {
            dependency.parameter(Parameter::query("limit", Schema::integer()))
        };
        let description = items("/items")
            .dependency(paging)
            .dependency(|dependency| {
                dependency
                    .parameter(Parameter::header("X-Key", Schema::string()))
                    .body(Schema::integer())
            })
            .dependency(paging)
            .parameter(Parameter::header("x-key", Schema::string()))
            .body(Schema::integer());

        let inputs = flattened(&description).unwrap();

        assert_eq!(
            inputs.parameters,
            [
                Parameter::query("limit", Schema::integer()),
                Parameter::header("X-Key", Schema::string())
            ]
        );
        assert_eq!(inputs.body, Some(Schema::integer()));
    }

    #[test]
    fn rejects_groups_that_declare_the_same_name_differently() {
        let parameter = items("/items")
            .dependency(|dependency| dependency.parameter(Parameter::query("q", Schema::string())))
            .parameter(Parameter::query("q", Schema::string()).optional());
        let body = items("/items")
            .dependency(|dependency| dependency.body(Schema::string()))
            .body(Schema::integer());

        assert_eq!(
            check(&parameter),
            Err(RouteError::DuplicateDeclaration {
                path: "/items".to_owned(),
                location: ParameterLocation::Query,
                name: "q".to_owned()
            })
        );
        assert_eq!(
            check(&body),
            Err(RouteError::DuplicateBody {
                path: "/items".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_parameter_declared_twice_in_the_same_place() {
        let description = items("/items")
            .parameter(Parameter::query("q", Schema::string()))
            .parameter(Parameter::query("q", Schema::integer()));

        assert_eq!(
            check(&description),
            Err(RouteError::DuplicateDeclaration {
                path: "/items".to_owned(),
                location: ParameterLocation::Query,
                name: "q".to_owned()
            })
        );
    }

    #[test]
    fn rejects_header_names_that_differ_only_in_case() {
        let description = items("/items")
            .parameter(Parameter::header("x-token", Schema::string()))
            .parameter(Parameter::query("X-Token", Schema::string()))
            .parameter(Parameter::header("X-Token", Schema::string()));

        assert_eq!(
            check(&description),
            Err(RouteError::DuplicateDeclaration {
                path: "/items".to_owned(),
                location: ParameterLocation::Header,
                name: "X-Token".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_header_name_http_cannot_carry() {
        let description = items("/items").parameter(Parameter::header("x token", Schema::string()));

        assert_eq!(
            check(&description),
            Err(RouteError::InvalidHeaderName {
                path: "/items".to_owned(),
                name: "x token".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_path_parameter_missing_from_the_pattern() {
        let description =
            items("/items/{id}").parameter(Parameter::path("item_id", Schema::integer()));

        assert_eq!(
            check(&description),
            Err(RouteError::UnknownPathParameter {
                path: "/items/{id}".to_owned(),
                name: "item_id".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_pattern_parameter_without_a_declaration() {
        let description = items("/users/{user_id}/items/{item_id}")
            .parameter(Parameter::path("user_id", Schema::integer()))
            .parameter(Parameter::query("item_id", Schema::integer()));

        assert_eq!(
            check(&description),
            Err(RouteError::UndeclaredPathParameter {
                path: "/users/{user_id}/items/{item_id}".to_owned(),
                name: "item_id".to_owned()
            })
        );
    }

    #[test]
    fn rejects_an_optional_path_parameter() {
        for parameter in [
            Parameter::path("id", Schema::integer()).optional(),
            Parameter::path("id", Schema::integer()).with_default(1),
        ] {
            assert_eq!(
                check(&items("/items/{id}").parameter(parameter)),
                Err(RouteError::OptionalPathParameter {
                    path: "/items/{id}".to_owned(),
                    name: "id".to_owned()
                })
            );
        }
    }

    #[test]
    fn rejects_parameter_types_a_request_cannot_carry() {
        let object = Schema::object([Field::new("a", Schema::string())]);
        let cases = [
            (
                items("/items/{id}")
                    .parameter(Parameter::path("id", Schema::array(Schema::integer()))),
                ParameterLocation::Path,
                "id",
            ),
            (
                items("/items").parameter(Parameter::query("filter", object.clone())),
                ParameterLocation::Query,
                "filter",
            ),
            (
                items("/items")
                    .parameter(Parameter::query("filter", Schema::array(object.clone()))),
                ParameterLocation::Query,
                "filter",
            ),
            (
                items("/items").parameter(Parameter::query("node", Schema::reference("Node"))),
                ParameterLocation::Query,
                "node",
            ),
            (
                items("/items").parameter(Parameter::header("x-filter", object)),
                ParameterLocation::Header,
                "x-filter",
            ),
            (
                items("/items").parameter(Parameter::cookie(
                    "session",
                    Schema::array(Schema::string()),
                )),
                ParameterLocation::Cookie,
                "session",
            ),
        ];

        for (description, location, name) in cases {
            assert_eq!(
                check(&description),
                Err(RouteError::UnsupportedParameterType {
                    path: description.path().to_owned(),
                    location,
                    name: name.to_owned()
                })
            );
        }
    }

    // text never holds null, so a nullable schema there could only stand for the inner one
    #[test]
    fn rejects_a_nullable_parameter_or_form_field() {
        let nullable = || Schema::nullable(Schema::integer());
        let parameters = [
            Parameter::path("item_id", nullable()),
            Parameter::query("item_id", nullable()),
            Parameter::query("item_id", Schema::array(nullable())),
            Parameter::header("item_id", nullable()),
            Parameter::cookie("item_id", nullable()),
        ];

        for parameter in parameters {
            let location = parameter.location();
            let path = match location {
                ParameterLocation::Path => "/items/{item_id}",
                _ => "/items",
            };
            assert_eq!(
                check(&items(path).parameter(parameter)),
                Err(RouteError::UnsupportedParameterType {
                    path: path.to_owned(),
                    location,
                    name: "item_id".to_owned()
                })
            );
        }
        for schema in [nullable(), Schema::array(nullable())] {
            let form = Schema::object([Field::new("rating", schema)]);
            assert_eq!(
                check(&items("/login").form_body(form)),
                Err(RouteError::UnsupportedFormFieldType {
                    path: "/login".to_owned(),
                    name: "rating".to_owned()
                })
            );
        }
    }

    #[test]
    fn checks_a_body_inside_a_nullable_schema_as_any_other() {
        let tag = Schema::model("Tag", [Field::new("label", Schema::string())]);
        let other_tag = Schema::model("Tag", [Field::new("label", Schema::integer())]);
        let body = |schema: Schema| items("/items").body(Schema::nullable(schema));
        let cases = [
            (
                body(Schema::object([
                    Field::new("id", Schema::integer()),
                    Field::new("id", Schema::string()),
                ])),
                RouteError::DuplicateField {
                    path: "/items".to_owned(),
                    location: SchemaLocation::Body,
                    name: "id".to_owned(),
                },
            ),
            (
                body(Schema::object([
                    Field::new("main", tag.clone()),
                    Field::new("other", Schema::nullable(other_tag)),
                ])),
                RouteError::ModelNameConflict {
                    path: "/items".to_owned(),
                    location: SchemaLocation::Body,
                    name: "Tag".to_owned(),
                },
            ),
            (
                body(Schema::reference("Node")),
                RouteError::UnresolvedReference {
                    path: "/items".to_owned(),
                    location: SchemaLocation::Body,
                    name: "Node".to_owned(),
                },
            ),
            (
                body(tree(serde_json::json!([{"label": 1, "children": []}]))),
                RouteError::InvalidDefault {
                    path: "/items".to_owned(),
                    location: SchemaLocation::Body,
                    name: "children".to_owned(),
                },
            ),
            (
                body(Schema::file()),
                RouteError::FileInJsonBody {
                    path: "/items".to_owned(),
                },
            ),
        ];

        for (description, error) in cases {
            assert_eq!(check(&description), Err(error));
        }
        assert_eq!(check(&body(tag)), Ok(()));
        assert!(keeps_decoder(Schema::nullable(Schema::integer())));
        assert!(!keeps_decoder(Schema::nullable(Schema::map(
            Schema::integer()
        ))));
    }

    #[test]
    fn rejects_a_second_body() {
        let two = items("/items")
            .body(Schema::string())
            .body(Schema::integer());
        let three = two.clone().body(Schema::boolean());

        for description in [two, three] {
            assert_eq!(
                check(&description),
                Err(RouteError::DuplicateBody {
                    path: "/items".to_owned()
                })
            );
        }
    }

    #[test]
    fn a_form_body_is_an_object_of_fields() {
        let model = Schema::model("Login", [Field::new("name", Schema::string())]);
        let form = items("/login").form_body(model.clone());

        assert_eq!(flattened(&form).unwrap().body, Some(model));
        for schema in [
            Schema::string(),
            Schema::array(Schema::string()),
            Schema::any(),
        ] {
            assert_eq!(
                check(&items("/login").form_body(schema)),
                Err(RouteError::FormBodyNotObject {
                    path: "/login".to_owned()
                })
            );
        }
    }

    #[test]
    fn a_form_field_is_a_scalar_or_a_list_of_scalars() {
        let address = Schema::model("Address", [Field::new("city", Schema::string())]);
        let fields = [
            Field::new("name", Schema::string()),
            Field::new("tags", Schema::array(Schema::integer())),
        ];
        let valid = items("/login").form_body(Schema::object(fields.clone()));

        assert!(check(&valid).is_ok());
        for schema in [
            address.clone(),
            Schema::array(address),
            Schema::array(Schema::array(Schema::string())),
        ] {
            let nested = fields
                .iter()
                .cloned()
                .chain([Field::new("address", schema)]);
            assert_eq!(
                check(&items("/login").form_body(Schema::object(nested))),
                Err(RouteError::UnsupportedFormFieldType {
                    path: "/login".to_owned(),
                    name: "address".to_owned()
                })
            );
        }
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn a_form_field_may_be_a_file_or_a_list_of_files() {
        let upload = Schema::object([
            Field::new("file", Schema::file()),
            Field::new("extra", Schema::array(Schema::file())),
        ]);

        assert!(check(&items("/upload").form_body(upload)).is_ok());
    }

    #[cfg(not(feature = "multipart"))]
    #[test]
    fn a_form_field_of_files_needs_the_multipart_feature() {
        for (name, schema) in [
            ("file", Schema::file()),
            ("extra", Schema::array(Schema::file())),
            ("set", Schema::set(Schema::file())),
        ] {
            let upload = Schema::object([
                Field::new("name", Schema::string()),
                Field::new(name, schema),
            ]);

            let error = check(&items("/upload").form_body(upload)).err().unwrap();

            assert_eq!(
                error,
                RouteError::FileNeedsMultipart {
                    path: "/upload".to_owned(),
                    name: name.to_owned()
                }
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "form field `{name}` of `/upload` is a file, which needs the `multipart` feature"
                )
            );
        }
        let text = Schema::object([Field::new("name", Schema::string())]);
        assert!(check(&items("/login").form_body(text)).is_ok());
    }

    #[test]
    fn only_a_form_body_holds_files() {
        let nested = Schema::object([Field::new(
            "files",
            Schema::array(Schema::object([Field::new("file", Schema::file())])),
        )]);
        for schema in [Schema::file(), nested] {
            assert_eq!(
                check(&items("/upload").body(schema)),
                Err(RouteError::FileInJsonBody {
                    path: "/upload".to_owned()
                })
            );
        }
        let query = Parameter::query("file", Schema::file());
        assert!(matches!(
            check(&items("/upload").parameter(query)),
            Err(RouteError::UnsupportedParameterType { .. })
        ));
    }

    #[test]
    fn rejects_a_body_read_as_required_in_one_place_and_optional_in_another() {
        let item = || Schema::object([Field::new("name", Schema::string())]);
        let optional_then_required = items("/items")
            .dependency(|dependency| dependency.optional_body(item()))
            .body(item());
        let required_then_optional = items("/items")
            .dependency(|dependency| dependency.body(item()))
            .optional_body_with_decoder(item(), Anything);

        for description in [optional_then_required, required_then_optional] {
            assert_eq!(
                check(&description),
                Err(RouteError::BodyRequiredAndOptional {
                    path: "/items".to_owned()
                })
            );
        }
    }

    #[test]
    fn reads_an_optional_body_read_in_two_places_once() {
        let item = || Schema::object([Field::new("name", Schema::string())]);
        let twice = items("/items")
            .dependency(|dependency| dependency.optional_body_with_decoder(item(), Anything))
            .optional_body(item());

        let inputs = flattened(&twice).unwrap();

        assert_eq!(inputs.body, Some(item()));
        assert_eq!(inputs.body_presence, BodyPresence::Optional);
    }

    #[test]
    fn a_body_read_in_two_places_must_be_read_the_same_way() {
        let login = || Schema::object([Field::new("name", Schema::string())]);
        let twice = items("/login")
            .dependency(|dependency| dependency.form_body(login()))
            .form_body(login());
        let json_then_form = items("/login")
            .dependency(|dependency| dependency.body(login()))
            .form_body(login());
        let form_then_json = items("/login")
            .dependency(|dependency| dependency.form_body(login()))
            .body(login());
        let form_then_optional_json = items("/login")
            .dependency(|dependency| dependency.form_body(login()))
            .optional_body(login());

        assert_eq!(flattened(&twice).unwrap().encoding, BodyEncoding::Form);
        for description in [json_then_form, form_then_json, form_then_optional_json] {
            assert_eq!(
                check(&description),
                Err(RouteError::DuplicateBody {
                    path: "/login".to_owned()
                })
            );
        }
    }

    #[test]
    fn rejects_a_body_object_with_the_same_field_twice() {
        let nested = Schema::array(Schema::object([
            Field::new("id", Schema::integer()),
            Field::new("id", Schema::string()),
        ]));
        let description = items("/items").body(Schema::object([Field::new("items", nested)]));

        assert_eq!(
            check(&description),
            Err(RouteError::DuplicateField {
                path: "/items".to_owned(),
                location: SchemaLocation::Body,
                name: "id".to_owned()
            })
        );
    }

    // the core fills a default in without validating it, so serde would be the first to see a wrong one
    #[test]
    fn rejects_a_default_that_validation_would_not_return_unchanged() {
        let parameter = items("/items")
            .parameter(Parameter::query("limit", Schema::integer()).with_default("ten"));
        let as_text = items("/items")
            .parameter(Parameter::query("limit", Schema::integer()).with_default("20"));
        let nested = items("/items").body(Schema::object([Field::new(
            "tags",
            Schema::array(Schema::object([
                Field::new("label", Schema::string()).with_default(3)
            ])),
        )]));
        let query = SchemaLocation::Parameter(ParameterLocation::Query);

        assert_eq!(
            check(&parameter).unwrap_err().to_string(),
            "query parameter of `/items` has a default for `limit` that is not a valid value of its schema"
        );
        for (description, location, name) in [
            (parameter, query, "limit"),
            (as_text, query, "limit"),
            (nested, SchemaLocation::Body, "label"),
        ] {
            assert_eq!(
                check(&description),
                Err(RouteError::InvalidDefault {
                    path: "/items".to_owned(),
                    location,
                    name: name.to_owned()
                })
            );
        }
    }

    #[test]
    fn rejects_a_constraint_that_does_not_apply_wherever_it_is() {
        let parameter =
            items("/items").parameter(Parameter::query("limit", Schema::boolean().max_length(3)));
        let body = items("/items").body(Schema::object([Field::new(
            "name",
            Schema::string().pattern("("),
        )]));
        let response = items("/items").response(
            ResponseDescription::new(StatusCode::OK, "Successful Response")
                .with_schema(Schema::integer().multiple_of(0)),
        );

        assert_eq!(
            check(&parameter),
            Err(RouteError::InvalidConstraint {
                path: "/items".to_owned(),
                location: SchemaLocation::Parameter(ParameterLocation::Query),
                reason: "`max_length` of `limit` applies only to strings, lists, sets and maps"
                    .to_owned()
            })
        );
        assert_eq!(
            check(&parameter).unwrap_err().to_string(),
            "query parameter of `/items` has an invalid constraint: \
             `max_length` of `limit` applies only to strings, lists, sets and maps"
        );
        assert!(matches!(
            check(&body),
            Err(RouteError::InvalidConstraint { location: SchemaLocation::Body, reason, .. })
                if reason.starts_with(if cfg!(feature = "regex") {
                    "`pattern` of `name` is not a valid regular expression"
                } else {
                    "`pattern` of `name` needs the `regex` feature"
                })
        ));
        assert!(matches!(
            check(&response),
            Err(RouteError::InvalidConstraint { location: SchemaLocation::Response(StatusCode::OK), reason, .. })
                if reason == "`multiple_of` must be greater than 0"
        ));
    }

    #[test]
    fn rejects_unknown_fields_on_a_schema_that_is_not_an_object() {
        let parameter = items("/items").parameter(Parameter::query(
            "tags",
            Schema::array(Schema::string()).unknown_fields(UnknownFields::Forbid),
        ));
        let field = items("/items").body(Schema::object([Field::new(
            "owner",
            Schema::string().unknown_fields(UnknownFields::Forbid),
        )]));

        assert_eq!(
            check(&parameter),
            Err(RouteError::InvalidConstraint {
                path: "/items".to_owned(),
                location: SchemaLocation::Parameter(ParameterLocation::Query),
                reason: "`unknown_fields` of `tags` applies only to objects and models".to_owned()
            })
        );
        assert!(matches!(
            check(&field),
            Err(RouteError::InvalidConstraint { location: SchemaLocation::Body, reason, .. })
                if reason == "`unknown_fields` of `owner` applies only to objects and models"
        ));
    }

    // the default is validated too, constraints and all
    #[test]
    fn rejects_a_default_its_constraints_refuse() {
        let description = items("/items").parameter(
            Parameter::query("limit", Schema::integer().greater_than(0)).with_default(0),
        );

        assert!(matches!(
            check(&description),
            Err(RouteError::InvalidDefault { name, .. }) if name == "limit"
        ));
    }

    #[test]
    fn checks_the_default_of_a_nullable_field_unless_it_is_null() {
        let limit = || Schema::integer().greater_than(0);
        let valid = items("/items")
            .parameter(
                Parameter::query("limit", limit())
                    .optional()
                    .with_default(5),
            )
            .parameter(
                Parameter::query("page", limit())
                    .with_default(serde_json::Value::Null)
                    .optional(),
            );
        let invalid = items("/items").parameter(
            Parameter::query("limit", limit())
                .with_default(0)
                .optional(),
        );
        let null_without_optional = items("/items")
            .parameter(Parameter::query("limit", limit()).with_default(serde_json::Value::Null));

        assert_eq!(check(&valid), Ok(()));
        for description in [invalid, null_without_optional] {
            assert!(matches!(
                check(&description),
                Err(RouteError::InvalidDefault { name, .. }) if name == "limit"
            ));
        }
    }

    #[test]
    fn refuses_a_default_on_a_kept_missing_field_given_before_or_after() {
        let body = |field: Field| items("/items").body(Schema::object([field]));
        let count = || Field::new("count", Schema::integer());
        let given = [
            count().with_default(1).keep_missing(),
            count().keep_missing().with_default(1),
            count().optional().with_default(1).keep_missing(),
        ];

        for field in given {
            assert!(matches!(
                check(&body(field)),
                Err(RouteError::InvalidDefault { name, .. }) if name == "count"
            ));
        }
        for field in [count().keep_missing(), count().optional().keep_missing()] {
            assert_eq!(check(&body(field.clone().optional())), Ok(()));
            assert_eq!(check(&body(field)), Ok(()));
        }
    }

    // text never holds null, so a missing value could not be told from one
    #[test]
    fn refuses_a_kept_missing_parameter_or_form_field() {
        let kept = || Field::new("count", Schema::integer()).keep_missing();
        for location in [
            ParameterLocation::Query,
            ParameterLocation::Header,
            ParameterLocation::Cookie,
        ] {
            assert_eq!(
                check(&items("/items").parameter(Parameter::new(location, kept()))),
                Err(RouteError::UnsupportedParameterType {
                    path: "/items".to_owned(),
                    location,
                    name: "count".to_owned()
                })
            );
        }
        assert_eq!(
            check(
                &items("/items/{count}").parameter(Parameter::new(ParameterLocation::Path, kept()))
            ),
            Err(RouteError::OptionalPathParameter {
                path: "/items/{count}".to_owned(),
                name: "count".to_owned()
            })
        );
        assert_eq!(
            check(&items("/items").form_body(Schema::object([kept()]))),
            Err(RouteError::UnsupportedFormFieldType {
                path: "/items".to_owned(),
                name: "count".to_owned()
            })
        );
    }

    #[test]
    fn refuses_a_kept_missing_field_at_any_depth_of_a_response() {
        let kept = Schema::object([Field::new("count", Schema::integer()).keep_missing()]);
        let schemas = [
            kept.clone(),
            Schema::array(Schema::object([Field::new("inner", kept.clone())])),
            Schema::map(Schema::nullable(kept.clone())),
        ];

        for schema in schemas {
            let description = items("/items")
                .response(ResponseDescription::success(StatusCode::OK).with_schema(schema));
            assert_eq!(
                check(&description),
                Err(RouteError::KeptMissingInResponse {
                    path: "/items".to_owned(),
                    status: StatusCode::OK,
                    name: "count".to_owned()
                })
            );
        }
        let plain =
            items("/items").response(ResponseDescription::success(StatusCode::OK).with_schema(
                Schema::object([Field::new("count", Schema::integer()).optional()]),
            ));
        assert_eq!(check(&plain), Ok(()));
        assert_eq!(check(&items("/items").body(kept)), Ok(()));
    }

    #[test]
    fn accepts_defaults_of_their_own_schema() {
        let description = items("/items")
            .parameter(Parameter::query("limit", Schema::integer()).with_default(20))
            .parameter(Parameter::query("tag", Schema::array(Schema::string())).with_default(["a"]))
            .body(Schema::object([Field::new(
                "tags",
                Schema::array(Schema::object([Field::new("label", Schema::string())])),
            )
            .with_default(serde_json::json!([{"label": "new"}]))]));

        assert_eq!(check(&description), Ok(()));
    }

    fn tree(default: serde_json::Value) -> Schema {
        Schema::model(
            "Node",
            [
                Field::new("label", Schema::string()),
                Field::new("children", Schema::array(Schema::reference("Node")))
                    .with_default(default),
            ],
        )
    }

    #[test]
    fn rejects_a_reference_outside_a_model_of_its_name() {
        let bare = items("/items").body(Schema::reference("Node"));
        let elsewhere = items("/items").body(Schema::model(
            "Tree",
            [Field::new("root", Schema::reference("Node"))],
        ));
        let unnamed = items("/items").body(Schema::object([Field::new(
            "root",
            Schema::reference("Node"),
        )]));

        for description in [bare, elsewhere, unnamed] {
            assert_eq!(
                check(&description),
                Err(RouteError::UnresolvedReference {
                    path: "/items".to_owned(),
                    location: SchemaLocation::Body,
                    name: "Node".to_owned()
                })
            );
        }
    }

    #[test]
    fn checks_defaults_inside_a_model_that_contains_itself() {
        let valid = items("/items").body(Schema::array(tree(
            serde_json::json!([{"label": "leaf", "children": []}]),
        )));
        let invalid = items("/items").body(tree(serde_json::json!([{"label": 1, "children": []}])));

        assert_eq!(check(&valid), Ok(()));
        assert_eq!(
            check(&invalid),
            Err(RouteError::InvalidDefault {
                path: "/items".to_owned(),
                location: SchemaLocation::Body,
                name: "children".to_owned()
            })
        );
    }

    #[test]
    fn rejects_two_different_models_of_one_name_in_a_body() {
        let tag = Schema::model("Tag", [Field::new("label", Schema::string())]);
        let other_tag = Schema::model("Tag", [Field::new("label", Schema::integer())]);
        let conflicting = items("/items").body(Schema::object([
            Field::new("main", tag.clone()),
            Field::new("others", Schema::array(other_tag)),
        ]));
        let repeated = items("/items").body(Schema::object([
            Field::new("main", tag.clone()),
            Field::new("others", Schema::array(tag)),
        ]));

        assert_eq!(
            check(&conflicting),
            Err(RouteError::ModelNameConflict {
                path: "/items".to_owned(),
                location: SchemaLocation::Body,
                name: "Tag".to_owned()
            })
        );
        assert_eq!(check(&repeated), Ok(()));
    }

    #[test]
    fn rejects_a_body_for_a_status_sent_without_one() {
        for status in [
            StatusCode::CONTINUE,
            StatusCode::NO_CONTENT,
            StatusCode::NOT_MODIFIED,
        ] {
            let listed = items("/items").response(
                ResponseDescription::new(status, "Nothing").with_schema(Schema::integer()),
            );
            let moved = items("/items")
                .response(
                    ResponseDescription::new(StatusCode::OK, "Successful Response")
                        .with_schema(Schema::integer()),
                )
                .with_status(status);

            for description in [listed, moved] {
                assert_eq!(
                    check(&description),
                    Err(RouteError::BodyForBodilessStatus {
                        path: "/items".to_owned(),
                        status
                    })
                );
            }
        }
        let without_body = items("/items")
            .response(ResponseDescription::new(StatusCode::NO_CONTENT, "Deleted"))
            .with_status(StatusCode::NO_CONTENT);
        assert!(check(&without_body).is_ok());
    }

    #[test]
    fn checks_the_schema_of_each_response() {
        let twice = Schema::object([
            Field::new("id", Schema::integer()),
            Field::new("id", Schema::integer()),
        ]);
        let duplicate = items("/items").response(
            ResponseDescription::new(StatusCode::NOT_FOUND, "Missing").with_schema(twice),
        );
        let unresolved = items("/items").response(
            ResponseDescription::new(StatusCode::OK, "A node")
                .with_schema(Schema::reference("Node")),
        );
        let wrong_default = items("/items").response(
            ResponseDescription::new(StatusCode::CREATED, "Created").with_schema(Schema::object([
                Field::new("label", Schema::string()).with_default(3),
            ])),
        );

        let duplicate = check(&duplicate).unwrap_err();

        assert_eq!(
            duplicate,
            RouteError::DuplicateField {
                path: "/items".to_owned(),
                location: SchemaLocation::Response(StatusCode::NOT_FOUND),
                name: "id".to_owned()
            }
        );
        assert_eq!(
            duplicate.to_string(),
            "response 404 of `/items` has the field `id` more than once in one object"
        );
        assert_eq!(
            check(&unresolved),
            Err(RouteError::UnresolvedReference {
                path: "/items".to_owned(),
                location: SchemaLocation::Response(StatusCode::OK),
                name: "Node".to_owned()
            })
        );
        assert_eq!(
            check(&wrong_default).unwrap_err().to_string(),
            "response 201 of `/items` has a default for `label` that is not a valid value of its schema"
        );
    }
}
