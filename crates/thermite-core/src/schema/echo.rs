use serde_json::{Map, Value};

use super::{Field, Kind, Models, Schema, Text};
use crate::validation::escaped_length;

// what a password is echoed as, wherever it sits in an error's input, the same ten stars whatever its length
const MASK: &str = "**********";

// the input an error echoes: each password masked, then cut to `limit` bytes of compact JSON
pub(super) fn echo(
    schema: Option<&Schema>,
    value: &Value,
    models: &Models<'_>,
    limit: usize,
) -> Value {
    let mut cutter = Cutter::new(limit);
    cutter
        .value(schema, value, models)
        .unwrap_or_else(|| smallest(schema, value))
}

// what a value whose schema holds a password, sent in another shape, is echoed as
pub(super) fn echo_masked(limit: usize) -> Value {
    Cutter::new(limit)
        .string(MASK)
        .unwrap_or_else(|| Value::from(""))
}

// as `echo`, for the items of a list or set of `items`
pub(super) fn echo_list(
    items: &Schema,
    elements: &[Value],
    models: &Models<'_>,
    limit: usize,
) -> Value {
    Cutter::new(limit)
        .array(Some(items), elements, models)
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

// as `echo`, for the members of an object or map, each echoed by the schema `schema_of` gives its key
pub(super) fn echo_members<'fields>(
    schema_of: impl Fn(&str) -> Option<&'fields Schema>,
    members: &Map<String, Value>,
    models: &Models<'_>,
    limit: usize,
) -> Value {
    Cutter::new(limit)
        .object(schema_of, members, models)
        .unwrap_or_else(|| Value::Object(Map::new()))
}

// an input with no schema to mask by, such as an unknown query parameter
pub(crate) fn echo_unknown(value: &Value, limit: usize) -> Value {
    echo(None, value, &Models::default(), limit)
}

// whether a password sits anywhere in a value of `schema`, which a value of another shape is masked for
pub(super) fn holds_password<'schema>(
    schema: &'schema Schema,
    models: &Models<'schema>,
    walked: &mut Vec<&'schema str>,
) -> bool {
    match &schema.kind {
        Kind::String(Text::Password) => true,
        Kind::Array(items) | Kind::Set(items) | Kind::Map(items) | Kind::Nullable(items) => {
            holds_password(items, models, walked)
        }
        Kind::Object { name, fields } => {
            fields_hold_password(name.as_deref(), fields, models, walked)
        }
        Kind::Reference(name) if !walked.contains(&name.as_str()) => models
            .find(name)
            .is_some_and(|model| holds_password(model, models, walked)),
        _ => false,
    }
}

// as `holds_password`, for the fields of an object named `name` when it is a model
pub(super) fn fields_hold_password<'schema>(
    name: Option<&'schema str>,
    fields: &'schema [Field],
    models: &Models<'schema>,
    walked: &mut Vec<&'schema str>,
) -> bool {
    walked.extend(name);
    fields
        .iter()
        .any(|field| holds_password(field.schema(), models, walked))
}

fn field_schema<'schema>(fields: &'schema [Field], key: &str) -> Option<&'schema Schema> {
    fields
        .iter()
        .find(|field| field.name() == key)
        .map(Field::schema)
}

// what a value that can't be cut to fit is echoed as: the empty value of its type, or null
fn smallest(schema: Option<&Schema>, value: &Value) -> Value {
    let is_password = schema.is_some_and(|schema| schema.kind == Kind::String(Text::Password));
    match value {
        _ if is_password => Value::from(""),
        Value::String(_) => Value::from(""),
        Value::Array(_) => Value::Array(Vec::new()),
        Value::Object(_) => Value::Object(Map::new()),
        Value::Null | Value::Bool(_) | Value::Number(_) => Value::Null,
    }
}

// copies a value while its JSON fits the bytes left, stopping at the first one cut short
struct Cutter {
    left: usize,
    cut: bool,
}

impl Cutter {
    fn new(limit: usize) -> Self {
        Self {
            left: limit,
            cut: false,
        }
    }

    fn take(&mut self, bytes: usize) -> bool {
        if bytes > self.left {
            self.cut = true;
            return false;
        }
        self.left -= bytes;
        true
    }

    // None when not even the value's brackets or quotes fit, having taken nothing
    fn value<'schema>(
        &mut self,
        schema: Option<&'schema Schema>,
        value: &Value,
        models: &'schema Models<'schema>,
    ) -> Option<Value> {
        let schema = match schema.map(|schema| &schema.kind) {
            Some(Kind::Reference(name)) => models.find(name),
            _ => schema,
        };
        let Some(schema) = schema else {
            return self.unknown(value, models);
        };
        match (&schema.kind, value) {
            (Kind::String(Text::Password), _) => self.string(MASK),
            (Kind::Nullable(inner), _) => self.value(Some(inner), value, models),
            (Kind::Array(items) | Kind::Set(items), Value::Array(elements)) => {
                self.array(Some(items), elements, models)
            }
            (Kind::Map(values), Value::Object(members)) => {
                self.object(|_| Some(values.as_ref()), members, models)
            }
            (Kind::Object { name, fields }, Value::Object(members)) => {
                let inner = models.within(name.as_deref(), schema);
                self.object(|key| field_schema(fields, key), members, &inner)
            }
            _ if holds_password(schema, models, &mut Vec::new()) => self.string(MASK),
            _ => self.unknown(value, models),
        }
    }

    fn unknown<'schema>(
        &mut self,
        value: &Value,
        models: &'schema Models<'schema>,
    ) -> Option<Value> {
        match value {
            Value::String(text) => self.string(text),
            Value::Array(elements) => self.array(None, elements, models),
            Value::Object(members) => self.object(|_| None, members, models),
            scalar => self.take(scalar.to_string().len()).then(|| scalar.clone()),
        }
    }

    fn string(&mut self, text: &str) -> Option<Value> {
        if !self.take(2) {
            return None;
        }
        let mut end = 0;
        for (position, character) in text.char_indices() {
            if !self.take(escaped_length(character)) {
                break;
            }
            end = position + character.len_utf8();
        }
        Some(Value::from(&text[..end]))
    }

    fn array<'schema>(
        &mut self,
        items: Option<&'schema Schema>,
        elements: &[Value],
        models: &'schema Models<'schema>,
    ) -> Option<Value> {
        if !self.take(2) {
            return None;
        }
        let mut kept = Vec::new();
        for element in elements {
            let separator = usize::from(!kept.is_empty());
            if !self.take(separator) {
                break;
            }
            let Some(element) = self.value(items, element, models) else {
                self.left += separator;
                break;
            };
            kept.push(element);
            if self.cut {
                break;
            }
        }
        Some(Value::Array(kept))
    }

    fn object<'fields>(
        &mut self,
        schema_of: impl Fn(&str) -> Option<&'fields Schema>,
        members: &Map<String, Value>,
        models: &Models<'_>,
    ) -> Option<Value> {
        if !self.take(2) {
            return None;
        }
        let mut kept = Map::new();
        for (key, member) in members {
            // a key is kept whole, with its quotes, its colon and the separator before it
            let key_length =
                3 + usize::from(!kept.is_empty()) + key.chars().map(escaped_length).sum::<usize>();
            if !self.take(key_length) {
                break;
            }
            let Some(member) = self.value(schema_of(key), member, models) else {
                self.left += key_length;
                break;
            };
            kept.insert(key.clone(), member);
            if self.cut {
                break;
            }
        }
        Some(Value::Object(kept))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn echoed(schema: &Schema, value: &Value, limit: usize) -> Value {
        echo(Some(schema), value, &Models::default(), limit)
    }

    fn login() -> Schema {
        Schema::model(
            "Login",
            [
                Field::new("username", Schema::string()),
                Field::new("password", Schema::password()),
            ],
        )
    }

    #[test]
    fn echoes_a_value_that_fits_as_it_is() {
        let value = json!({"a": [1, "two", null, true, 2.5], "b": {"c": "\u{e9}\n"}});
        let length = value.to_string().len();

        assert_eq!(echoed(&Schema::any(), &value, length), value);
        assert_eq!(echo_unknown(&value, length), value);
    }

    #[test]
    fn cuts_a_string_at_the_last_whole_character_that_fits() {
        let text = json!("ab\u{e9}\ncd");

        assert_eq!(echoed(&Schema::string(), &text, 4), json!("ab"));
        assert_eq!(echoed(&Schema::string(), &text, 5), json!("ab"));
        assert_eq!(echoed(&Schema::string(), &text, 6), json!("ab\u{e9}"));
        assert_eq!(echoed(&Schema::string(), &text, 7), json!("ab\u{e9}"));
        assert_eq!(echoed(&Schema::string(), &text, 8), json!("ab\u{e9}\n"));
        assert_eq!(echoed(&Schema::string(), &text, 2), json!(""));
        assert_eq!(echoed(&Schema::string(), &text, 0), json!(""));
    }

    #[test]
    fn keeps_the_leading_items_and_members_that_fit() {
        let list = json!([1, 22, 333]);
        let object = json!({"a": 1, "b": 22});

        assert_eq!(echoed(&Schema::any(), &list, 7), json!([1, 22]));
        assert_eq!(echoed(&Schema::any(), &list, 5), json!([1]));
        assert_eq!(echoed(&Schema::any(), &list, 1), json!([]));
        assert_eq!(
            echoed(&Schema::any(), &object, 14),
            json!({"a": 1, "b": 22})
        );
        assert_eq!(echoed(&Schema::any(), &object, 13), json!({"a": 1}));
        assert_eq!(echoed(&Schema::any(), &object, 6), json!({}));
        assert_eq!(echoed(&Schema::any(), &object, 1), json!({}));
    }

    #[test]
    fn stops_after_an_item_cut_short() {
        let list = json!(["abcdef", "g"]);

        assert_eq!(echoed(&Schema::any(), &list, 8), json!(["abcd"]));
        assert_eq!(
            echoed(&Schema::any(), &json!({"a": "bcd", "e": 1}), 9),
            json!({"a": "b"})
        );
    }

    #[test]
    fn a_number_or_boolean_that_does_not_fit_is_null() {
        assert_eq!(echoed(&Schema::integer(), &json!(123_456), 5), json!(null));
        assert_eq!(echoed(&Schema::boolean(), &json!(false), 4), json!(null));
        assert_eq!(echoed(&Schema::boolean(), &json!(false), 5), json!(false));
    }

    #[test]
    fn masks_a_password_whatever_it_holds() {
        for value in [json!("hunter2"), json!(42), json!(["a", "b"]), json!(null)] {
            assert_eq!(
                echoed(&Schema::password(), &value, 1024),
                json!("**********")
            );
        }
        assert_eq!(
            echoed(&Schema::password(), &json!("hunter2"), 5),
            json!("***")
        );
        assert_eq!(echoed(&Schema::password(), &json!("hunter2"), 1), json!(""));
    }

    #[test]
    fn masks_passwords_inside_objects_lists_maps_and_references() {
        let node = Schema::model(
            "Node",
            [
                Field::new("secret", Schema::password()),
                Field::new("children", Schema::array(Schema::reference("Node"))),
            ],
        );
        let schema = Schema::model(
            "Outer",
            [
                Field::new("logins", Schema::array(login())),
                Field::new("by_name", Schema::map(Schema::password())),
                Field::new("tree", node),
            ],
        );
        let value = json!({
            "logins": [{"username": "ada", "password": "p1"}],
            "by_name": {"ada": "p2"},
            "tree": {"secret": "p3", "children": [{"secret": "p4", "children": []}]},
            "password": "unknown, so not a field",
        });

        assert_eq!(
            echoed(&schema, &value, 1024),
            json!({
                "logins": [{"username": "ada", "password": "**********"}],
                "by_name": {"ada": "**********"},
                "tree": {"secret": "**********", "children": [{"secret": "**********", "children": []}]},
                "password": "unknown, so not a field",
            })
        );
    }

    #[test]
    fn masks_a_member_sent_in_another_shape_when_it_would_hold_a_password() {
        let schema = Schema::object([
            Field::new("logins", Schema::array(login())),
            Field::new("keys", Schema::set(Schema::map(Schema::password()))),
            Field::new("names", Schema::array(Schema::string())),
            Field::new("pins", Schema::set(Schema::password())),
        ]);
        let value = json!({
            "logins": {"password": "p1"},
            "keys": "p2",
            "names": {"password": "not one"},
            "pins": ["1234"],
        });

        assert_eq!(
            echoed(&schema, &value, 1024),
            json!({
                "logins": "**********",
                "keys": "**********",
                "names": {"password": "not one"},
                "pins": ["**********"],
            })
        );
        assert_eq!(echo_masked(5), json!("***"));
        assert_eq!(echo_masked(1), json!(""));
    }

    #[test]
    fn echoes_the_members_and_items_of_a_value_already_taken_apart() {
        let fields = [Field::new("password", Schema::password())];
        let members: Map<String, Value> = [("password", json!("secret")), ("other", json!(1))]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        let schema_of = |key: &str| field_schema(&fields, key);
        let models = Models::default();

        assert_eq!(
            echo_members(schema_of, &members, &models, 1024),
            json!({"password": "**********", "other": 1})
        );
        assert_eq!(echo_members(schema_of, &members, &models, 1), json!({}));
        assert_eq!(
            echo_list(&Schema::password(), &[json!("a"), json!(1)], &models, 1024),
            json!(["**********", "**********"])
        );
        assert_eq!(
            echo_list(&Schema::string(), &[json!("a")], &models, 1),
            json!([])
        );
    }

    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<String>().prop_map(Value::from),
        ];
        leaf.prop_recursive(4, 64, 8, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
                prop::collection::btree_map(any::<String>(), inner, 0..8)
                    .prop_map(|members| Value::Object(members.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #[test]
        fn never_writes_more_than_the_limit_and_keeps_what_fits(
            value in json_value(),
            limit in 2_usize..400,
        ) {
            let echoed = echo_unknown(&value, limit);
            let length = echoed.to_string().len();

            prop_assert!(length <= limit.max(4), "{length} > {limit}");
            if value.to_string().len() <= limit {
                prop_assert_eq!(echoed, value);
            }
        }
    }
}
