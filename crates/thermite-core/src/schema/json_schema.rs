use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::{Field, IntegerRange, Kind, Presence, Schema, Text, json_integer};

pub(crate) type JsonSchema = Map<String, Value>;

// the schemas a document refers to by name; None marks one the document itself adds
#[derive(Debug, Default)]
pub(crate) struct Components<'schema> {
    schemas: BTreeMap<&'schema str, (Option<&'schema Schema>, JsonSchema)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NameConflict(pub(crate) String);

impl<'schema> Components<'schema> {
    // added before any model, so a model of the same name is the one that conflicts
    pub(crate) fn add_built_in(&mut self, name: &'schema str, schema: JsonSchema) {
        self.schemas.insert(name, (None, schema));
    }

    // sorted by name
    pub(crate) fn into_json(self) -> JsonSchema {
        self.schemas
            .into_iter()
            .map(|(name, (_, schema))| (name.to_owned(), Value::Object(schema)))
            .collect()
    }

    // a model or an enumeration, described the first time it is met
    fn named(
        &mut self,
        name: &'schema str,
        named: &'schema Schema,
        describe: impl FnOnce(&mut Self) -> Result<JsonSchema, NameConflict>,
    ) -> Result<JsonSchema, NameConflict> {
        match self.schemas.get(name) {
            Some((Some(known), _)) if *known == named => {}
            Some(_) => return Err(NameConflict(name.to_owned())),
            None => {
                let schema = describe(self)?;
                self.schemas.insert(name, (Some(named), schema));
            }
        }
        Ok(reference(name))
    }
}

// keys are sorted alphabetically, except the fields under `properties`
impl Schema {
    pub(crate) fn json_schema<'schema>(
        &'schema self,
        components: &mut Components<'schema>,
    ) -> Result<JsonSchema, NameConflict> {
        let mut schema = match &self.kind {
            Kind::String(Text::Plain) => of_type("string"),
            Kind::String(Text::Password) => of_format("password"),
            Kind::Integer(None) => of_type("integer"),
            Kind::Integer(Some(IntegerRange { minimum, maximum })) => entries([
                ("maximum", json_integer(*maximum)),
                ("minimum", json_integer(*minimum)),
                ("type", "integer".into()),
            ]),
            Kind::Number => of_type("number"),
            Kind::Boolean => of_type("boolean"),
            Kind::Array(items) => entries([
                ("items", Value::Object(items.json_schema(components)?)),
                ("type", "array".into()),
            ]),
            Kind::Set(items) => entries([
                ("items", Value::Object(items.json_schema(components)?)),
                ("type", "array".into()),
                ("uniqueItems", true.into()),
            ]),
            Kind::Map(values) => entries([
                (
                    "additionalProperties",
                    Value::Object(values.json_schema(components)?),
                ),
                ("type", "object".into()),
            ]),
            Kind::Object { name: None, fields } => object(self, fields, None, components)?,
            Kind::Object {
                name: Some(name),
                fields,
            } => components.named(name, self, |components| {
                object(self, fields, Some(name), components)
            })?,
            Kind::Enumeration { name, values } => components.named(name, self, |_| {
                Ok(entries([
                    ("enum", values.clone().into()),
                    ("title", name.as_str().into()),
                    ("type", "string".into()),
                ]))
            })?,
            Kind::Date => of_format("date"),
            Kind::Time => of_format("time"),
            Kind::DateTime(_) => of_format("date-time"),
            Kind::Uuid => of_format("uuid"),
            // the model it repeats encloses it, so the components describe that model
            Kind::Reference(name) => reference(name),
            Kind::Nullable(inner) => nullable(inner.json_schema(components)?),
            Kind::Any => JsonSchema::new(),
            Kind::File => entries([
                ("type", "string".into()),
                ("contentMediaType", "application/octet-stream".into()),
            ]),
        };
        if let Some(constraints) = &self.constraints {
            constraints.describe(&self.kind, &mut schema);
            schema.sort_keys();
        }
        Ok(schema)
    }
}

impl Field {
    pub(crate) fn json_schema<'schema>(
        &'schema self,
        components: &mut Components<'schema>,
    ) -> Result<JsonSchema, NameConflict> {
        let schema = self.schema.json_schema(components)?;
        let mut schema = match self.presence {
            Presence::Nullable(_) | Presence::KeptMissing(_) if !self.schema.is_nullable() => {
                nullable(schema)
            }
            Presence::Required
            | Presence::Default(_)
            | Presence::Nullable(_)
            | Presence::KeptMissing(_) => schema,
        };
        // a reference stands for the model, which carries its own title
        if !schema.contains_key("$ref") {
            schema.insert("title".to_owned(), title(&self.name).into());
        }
        // an optional field without a default shows no `default: null`; one with a default shows it
        match &self.presence {
            Presence::Required | Presence::Nullable(Value::Null) | Presence::KeptMissing(_) => {}
            Presence::Default(value) | Presence::Nullable(value) => {
                schema.insert("default".to_owned(), value.clone());
            }
        }
        schema.sort_keys();
        Ok(schema)
    }
}

// the default title: `item_id` becomes `Item Id`, each letter after a non-letter capitalised and the rest lowercased
pub(crate) fn title(name: &str) -> String {
    let mut title = String::with_capacity(name.len());
    let mut follows_letter = false;
    for character in name.chars() {
        if follows_letter {
            title.extend(character.to_lowercase());
        } else {
            title.extend(character.to_uppercase());
        }
        follows_letter = character.is_alphabetic();
    }
    title.replace('_', " ")
}

// `schema` is the object's own, whose fields are `fields`
fn object<'schema>(
    schema: &Schema,
    fields: &'schema [Field],
    title: Option<&str>,
    components: &mut Components<'schema>,
) -> Result<JsonSchema, NameConflict> {
    let mut properties = JsonSchema::new();
    for field in fields {
        properties.insert(
            field.name().to_owned(),
            Value::Object(field.json_schema(components)?),
        );
    }
    let required: Vec<Value> = fields
        .iter()
        .filter(|field| field.is_required())
        .map(|field| field.name().into())
        .collect();
    let mut object = JsonSchema::new();
    if schema.on_unknown_fields().forbids() {
        object.insert("additionalProperties".to_owned(), false.into());
    }
    object.insert("properties".to_owned(), Value::Object(properties));
    if !required.is_empty() {
        object.insert("required".to_owned(), Value::Array(required));
    }
    if let Some(title) = title {
        object.insert("title".to_owned(), title.into());
    }
    object.insert("type".to_owned(), "object".into());
    Ok(object)
}

fn nullable(schema: JsonSchema) -> JsonSchema {
    let null = Value::Object(of_type("null"));
    entries([("anyOf", Value::Array(vec![Value::Object(schema), null]))])
}

fn reference(name: &str) -> JsonSchema {
    entries([("$ref", format!("#/components/schemas/{name}").into())])
}

fn of_type(name: &str) -> JsonSchema {
    entries([("type", name.into())])
}

fn of_format(format: &str) -> JsonSchema {
    entries([("format", format.into()), ("type", "string".into())])
}

pub(crate) fn entries<const N: usize>(pairs: [(&str, Value); N]) -> JsonSchema {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::schema::UnknownFields;

    fn document(schema: &Schema) -> (Value, Value) {
        let mut components = Components::default();
        let json = schema.json_schema(&mut components).unwrap();
        (Value::Object(json), Value::Object(components.into_json()))
    }

    #[test]
    fn titles_names_by_capitalising_each_word() {
        assert_eq!(title("item_id"), "Item Id");
        assert_eq!(title("x-token"), "X-Token");
        assert_eq!(title("HTTP_version2b"), "Http Version2B");
    }

    #[test]
    fn writes_scalars_and_arrays_in_place() {
        let (schema, components) = document(&Schema::array(Schema::array(Schema::number())));

        assert_eq!(
            schema,
            json!({"items": {"items": {"type": "number"}, "type": "array"}, "type": "array"})
        );
        assert_eq!(components, json!({}));
    }

    #[test]
    fn writes_any_value_as_an_empty_schema() {
        let (schema, _) = document(&Schema::array(Schema::any()));

        assert_eq!(schema, json!({"items": {}, "type": "array"}));
    }

    #[test]
    fn describes_the_other_types() {
        let cases = [
            (Schema::integer(), json!({"type": "integer"})),
            (
                Schema::integer_between(-128, 127),
                json!({"maximum": 127, "minimum": -128, "type": "integer"}),
            ),
            (
                Schema::integer_between(i128::MIN, i128::MAX),
                json!({"maximum": u64::MAX, "minimum": i64::MIN, "type": "integer"}),
            ),
            (
                Schema::set(Schema::string()),
                json!({"items": {"type": "string"}, "type": "array", "uniqueItems": true}),
            ),
            (
                Schema::map(Schema::number()),
                json!({"additionalProperties": {"type": "number"}, "type": "object"}),
            ),
            (Schema::date(), json!({"format": "date", "type": "string"})),
            (Schema::time(), json!({"format": "time", "type": "string"})),
            (
                Schema::date_time(),
                json!({"format": "date-time", "type": "string"}),
            ),
            (
                Schema::naive_date_time(),
                json!({"format": "date-time", "type": "string"}),
            ),
            (Schema::uuid(), json!({"format": "uuid", "type": "string"})),
            (
                Schema::password(),
                json!({"format": "password", "type": "string"}),
            ),
        ];

        for (schema, expected) in cases {
            assert_eq!(document(&schema).0, expected);
        }
    }

    #[test]
    fn describes_an_object_forbidding_unknown_fields() {
        let fields = [Field::new("name", Schema::string())];
        let inline = Schema::object(fields.clone()).unknown_fields(UnknownFields::Forbid);
        let model = Schema::model("Login", fields.clone()).unknown_fields(UnknownFields::Forbid);

        let (schema, _) = document(&inline);
        let (reference, components) = document(&model);

        assert_eq!(
            schema.to_string(),
            r#"{"additionalProperties":false,"properties":{"name":{"title":"Name","type":"string"}},"required":["name"],"type":"object"}"#
        );
        assert_eq!(reference, json!({"$ref": "#/components/schemas/Login"}));
        assert_eq!(components["Login"]["additionalProperties"], false);
        assert_eq!(
            document(&Schema::object(fields).unknown_fields(UnknownFields::DecoderForbids)).0,
            document(&inline).0
        );
    }

    #[test]
    fn describes_an_enumeration_once_by_name() {
        let color = Schema::enumeration("Color", ["red", "green"]);
        let paint = Schema::object([
            Field::new("main", color.clone()),
            Field::new("trim", color).with_default("red"),
        ]);

        let (schema, components) = document(&paint);

        assert_eq!(
            schema["properties"],
            json!({
                "main": {"$ref": "#/components/schemas/Color"},
                "trim": {"$ref": "#/components/schemas/Color", "default": "red"}
            })
        );
        assert_eq!(
            components,
            json!({"Color": {"enum": ["red", "green"], "title": "Color", "type": "string"}})
        );
    }

    #[test]
    fn an_enumeration_and_a_model_cannot_share_a_name() {
        let model = Schema::model("Color", []);
        let enumeration = Schema::enumeration("Color", ["red"]);
        let mut components = Components::default();

        model.json_schema(&mut components).unwrap();
        let conflict = enumeration.json_schema(&mut components).err();

        assert_eq!(conflict, Some(NameConflict("Color".to_owned())));
    }

    #[test]
    fn describes_fields_by_presence() {
        let (schema, _) = document(&Schema::object([
            Field::new("name", Schema::string()),
            Field::new("size", Schema::integer()).optional(),
            Field::new("tags", Schema::array(Schema::boolean())).with_default(json!([true])),
        ]));

        assert_eq!(
            schema,
            json!({
                "properties": {
                    "name": {"title": "Name", "type": "string"},
                    "size": {"anyOf": [{"type": "integer"}, {"type": "null"}], "title": "Size"},
                    "tags": {
                        "default": [true],
                        "items": {"type": "boolean"},
                        "title": "Tags",
                        "type": "array"
                    }
                },
                "required": ["name"],
                "type": "object"
            })
        );
    }

    #[test]
    fn describes_a_nullable_field_with_a_default_whichever_order_it_was_given_in() {
        let optional_first = Field::new("limit", Schema::integer())
            .optional()
            .with_default(5);
        let default_first = Field::new("limit", Schema::integer())
            .with_default(5)
            .optional();
        let (schema, _) = document(&Schema::object([optional_first.clone()]));

        assert_eq!(optional_first, default_first);
        assert_eq!(
            schema["properties"]["limit"],
            json!({
                "anyOf": [{"type": "integer"}, {"type": "null"}],
                "default": 5,
                "title": "Limit"
            })
        );
        assert_eq!(schema.get("required"), None);
    }

    #[test]
    fn describes_a_kept_missing_field_as_not_required_and_nullable_once() {
        let (schema, _) = document(&Schema::object([
            Field::new("size", Schema::integer().less_than(10)).keep_missing(),
            Field::new("rating", Schema::nullable(Schema::integer())).keep_missing(),
        ]));

        assert_eq!(
            schema,
            json!({
                "properties": {
                    "size": {
                        "anyOf": [{"exclusiveMaximum": 10, "type": "integer"}, {"type": "null"}],
                        "title": "Size"
                    },
                    "rating": {
                        "anyOf": [{"type": "integer"}, {"type": "null"}],
                        "title": "Rating"
                    }
                },
                "type": "object"
            })
        );
    }

    #[test]
    fn describes_a_nullable_schema_as_any_of_it_and_null() {
        let tag = Schema::model("Tag", [Field::new("label", Schema::string())]);

        let (schema, components) = document(&Schema::nullable(tag));
        let (nullable_map, _) = document(&Schema::map(Schema::nullable(Schema::integer())));

        assert_eq!(
            schema,
            json!({"anyOf": [{"$ref": "#/components/schemas/Tag"}, {"type": "null"}]})
        );
        assert_eq!(components["Tag"]["title"], "Tag");
        assert_eq!(
            nullable_map,
            json!({
                "additionalProperties": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
                "type": "object"
            })
        );
    }

    #[test]
    fn an_optional_field_of_a_nullable_schema_is_null_only_once() {
        let rating = Schema::nullable(Schema::integer());
        let (schema, _) = document(&Schema::object([
            Field::new("rating", rating.clone()).optional(),
            Field::new("score", rating),
        ]));

        let null_once =
            json!({"anyOf": [{"type": "integer"}, {"type": "null"}], "title": "Rating"});
        assert_eq!(schema["properties"]["rating"], null_once);
        assert_eq!(
            schema["properties"]["score"],
            json!({"anyOf": [{"type": "integer"}, {"type": "null"}], "title": "Score"})
        );
        assert_eq!(schema["required"], json!(["score"]));
        assert_eq!(
            Schema::nullable(Schema::nullable(Schema::integer())),
            Schema::nullable(Schema::integer())
        );
        assert_eq!(Schema::nullable(Schema::any()), Schema::any());
        assert_eq!(document(&Schema::nullable(Schema::any())).0, json!({}));
    }

    #[test]
    fn refers_to_each_model_by_name_and_describes_it_once() {
        let tag = Schema::model("Tag", [Field::new("label", Schema::string())]);
        let item = Schema::model(
            "Item",
            [
                Field::new("main", tag.clone()),
                Field::new("other", tag.clone()).optional(),
                Field::new("all", Schema::array(tag)).with_default(json!([])),
            ],
        );

        let (schema, components) = document(&Schema::array(item));

        assert_eq!(
            schema,
            json!({"items": {"$ref": "#/components/schemas/Item"}, "type": "array"})
        );
        assert_eq!(
            components,
            json!({
                "Item": {
                    "properties": {
                        "main": {"$ref": "#/components/schemas/Tag"},
                        "other": {
                            "anyOf": [{"$ref": "#/components/schemas/Tag"}, {"type": "null"}],
                            "title": "Other"
                        },
                        "all": {
                            "default": [],
                            "items": {"$ref": "#/components/schemas/Tag"},
                            "title": "All",
                            "type": "array"
                        }
                    },
                    "required": ["main"],
                    "title": "Item",
                    "type": "object"
                },
                "Tag": {
                    "properties": {"label": {"title": "Label", "type": "string"}},
                    "required": ["label"],
                    "title": "Tag",
                    "type": "object"
                }
            })
        );
    }

    #[test]
    fn a_model_inside_itself_refers_to_its_own_description() {
        let node = Schema::model(
            "Node",
            [
                Field::new("parent", Schema::reference("Node")).optional(),
                Field::new("children", Schema::array(Schema::reference("Node"))),
            ],
        );

        let (schema, components) = document(&node);

        assert_eq!(schema, json!({"$ref": "#/components/schemas/Node"}));
        assert_eq!(
            components,
            json!({
                "Node": {
                    "properties": {
                        "parent": {
                            "anyOf": [{"$ref": "#/components/schemas/Node"}, {"type": "null"}],
                            "title": "Parent"
                        },
                        "children": {
                            "items": {"$ref": "#/components/schemas/Node"},
                            "title": "Children",
                            "type": "array"
                        }
                    },
                    "required": ["children"],
                    "title": "Node",
                    "type": "object"
                }
            })
        );
    }

    #[test]
    fn two_different_models_cannot_share_a_name() {
        let first = Schema::model("Item", [Field::new("name", Schema::string())]);
        let second = Schema::model("Item", [Field::new("name", Schema::integer())]);
        let mut components = Components::default();

        first.json_schema(&mut components).unwrap();
        let conflict = second.json_schema(&mut components).err();

        assert_eq!(conflict, Some(NameConflict("Item".to_owned())));
    }

    #[test]
    fn a_model_cannot_share_a_name_with_a_built_in_schema() {
        let model = Schema::model("ValidationError", []);
        let mut components = Components::default();

        components.add_built_in("ValidationError", of_type("object"));
        let conflict = model.json_schema(&mut components).err();

        assert_eq!(conflict, Some(NameConflict("ValidationError".to_owned())));
    }
}
