#[cfg(feature = "chrono")]
mod chrono;
mod standard;
#[cfg(feature = "time")]
mod time;
#[cfg(feature = "uuid")]
mod uuid;

use std::any::type_name;
use std::cell::RefCell;

use thermite_core::{Field, Schema, UnknownFields, Value};

#[diagnostic::on_unimplemented(
    message = "`{Self}` has no schema, so it cannot be validated or documented",
    label = "no schema for this type",
    note = "derive `Model` on a struct, or implement `ToSchema` for the type"
)]
/// A type with a schema, which validation checks against and the docs show.
///
/// It is implemented for `String`, every integer type up to 64 bits, `f64`, `bool`, [`Value`],
/// `Option<T>`, `Vec<T>`, `HashSet<T>` and `BTreeSet<T>`, `HashMap<String, T>` and
/// `BTreeMap<String, T>`, every [`Model`] and every enum deriving it. With the `chrono` feature
/// it is also implemented for chrono's `NaiveDate`, `NaiveTime`, `NaiveDateTime` and
/// `DateTime`, with the `time` feature for time's `Date`, and with the `uuid` feature for `Uuid`.
/// time's `OffsetDateTime` has none: a model field of it is read as RFC 3339 with
/// `#[serde(with = "time::serde::rfc3339")]`, which `#[derive(Model)]` documents as a date and time.
///
/// An `Option<T>` is [nullable](thermite_core::Schema::nullable): null or a `T`, which only JSON
/// can hold, so it is for bodies and outputs, such as `Json<Option<Item>>`. A model's `Option`
/// field is different: an optional field of the inner type's schema, which may be left out, and
/// which a query, header, cookie or form model can hold too.
pub trait ToSchema {
    /// The type's schema.
    fn schema() -> Schema;
}

/// A struct whose fields the extractors declare one by one; usually derived with [`#[derive(Model)]`](derive@crate::Model).
pub trait Model {
    /// The struct's fields, with their schemas and whether they are required.
    fn fields() -> Vec<Field>;

    /// The name the docs list the model under; by default the type's name without its module path.
    #[must_use]
    fn name() -> String {
        schema_name(type_name::<Self>())
    }

    /// What a body or query read into the model does with a key none of its fields has; ignored by default.
    ///
    /// `#[derive(Model)]` gives [`UnknownFields::DecoderForbids`] for a struct with
    /// `#[serde(deny_unknown_fields)]`, which a [`BodyDecoder`](thermite_core::BodyDecoder)
    /// that doesn't check the schema relies on,
    /// [`UnknownFields::Ignore`] for one with `#[model(unknown_fields = "ignore")]`, and
    /// [`UnknownFields::NotChosen`] for one with neither, which a route may send or read from
    /// the path, headers or cookies, while reading it from a body, a form or a query, even inside
    /// another model, fails with
    /// [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen). A model
    /// written by hand returns `DecoderForbids` only when its `Deserialize` refuses such keys too;
    /// [`UnknownFields::Forbid`] refuses them through validation alone.
    ///
    /// Read with [`Query`](crate::Query), a forbidding model refuses a query parameter nothing the
    /// route reads declares. Read with [`Header`](crate::Header) or [`Cookie`](crate::Cookie),
    /// it makes the app refuse to start with
    /// [`StartupError::UnknownFieldsInHeadersOrCookies`](crate::StartupError::UnknownFieldsInHeadersOrCookies),
    /// as those ignore them. A [`Path`](crate::Path) model may do either, as every path
    /// parameter is declared.
    #[must_use]
    fn unknown_fields() -> UnknownFields {
        UnknownFields::Ignore
    }
}

impl<T: Model> ToSchema for T {
    fn schema() -> Schema {
        match Describing::start::<T>() {
            Some(_describing) => {
                Schema::model(T::name(), T::fields()).unknown_fields(T::unknown_fields())
            }
            None => Schema::reference(T::name()),
        }
    }
}

thread_local! {
    static DESCRIBING: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

// the models whose fields are being built on this thread, so that one met again inside itself becomes a reference
struct Describing;

impl Describing {
    // keyed by the full type name, which tells apart two models that share a short name
    fn start<T: ?Sized>() -> Option<Self> {
        DESCRIBING.with_borrow_mut(|describing| {
            let key = type_name::<T>();
            if describing.contains(&key) {
                None
            } else {
                describing.push(key);
                Some(Self)
            }
        })
    }
}

// dropped even when `fields` panics, so a caught panic leaves no model marked on the thread
impl Drop for Describing {
    fn drop(&mut self) {
        DESCRIBING.with_borrow_mut(Vec::pop);
    }
}

// `app::Page<app::Item>` becomes `Page_Item_`, using only characters OpenAPI allows
fn schema_name(type_name: &str) -> String {
    let mut name = String::with_capacity(type_name.len());
    let mut segment_start = 0;
    let mut rest = type_name;
    while let Some(character) = rest.chars().next() {
        if let Some(after_separator) = rest.strip_prefix("::") {
            name.truncate(segment_start);
            rest = after_separator;
            continue;
        }
        if character.is_ascii_alphanumeric() || character == '_' {
            name.push(character);
        } else {
            name.push('_');
            segment_start = name.len();
        }
        rest = &rest[character.len_utf8()..];
    }
    name
}

#[diagnostic::on_unimplemented(
    message = "`{Self}` has no plain default",
    label = "`#[model(default)]` needs a type with a plain default",
    note = "give the value instead, as `#[model(default = ...)]`"
)]
/// A type with a plain default, which `#[model(default)]` gives a field the request leaves out.
pub trait DefaultValue {
    /// The default, as a JSON value.
    fn default_value() -> Value;
}

#[cfg(test)]
mod tests {
    use std::panic;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    struct Item;

    impl Model for Item {
        fn fields() -> Vec<Field> {
            vec![
                Field::new("name", String::schema()),
                Field::new("tags", Vec::<String>::schema()).with_default(Vec::<String>::new()),
            ]
        }
    }

    struct Page<T>(T);

    impl<T> Model for Page<T> {
        fn fields() -> Vec<Field> {
            Vec::new()
        }
    }

    // type_name's format may change between compilers, so this pins it on each toolchain bump
    #[test]
    fn a_model_is_named_after_its_type_without_module_paths() {
        assert_eq!(Item::name(), "Item");
        assert_eq!(Page::<Item>::name(), "Page_Item_");
        assert_eq!(Page::<(i64, &str)>::name(), "Page__i64___str__");
    }

    #[test]
    fn a_model_is_an_object_of_its_fields() {
        assert_eq!(
            Vec::<Item>::schema(),
            Schema::array(Schema::model(
                "Item",
                [
                    Field::new("name", Schema::string()),
                    Field::new("tags", Schema::array(Schema::string()))
                        .with_default(Vec::<String>::new()),
                ]
            ))
        );
    }

    mod outer {
        use super::*;

        pub(super) struct Item;

        impl Model for Item {
            fn fields() -> Vec<Field> {
                vec![Field::new("inner", super::inner::Item::schema())]
            }
        }
    }

    mod inner {
        use super::*;

        pub(super) struct Item;

        impl Model for Item {
            fn fields() -> Vec<Field> {
                vec![Field::new("label", String::schema())]
            }
        }
    }

    // registering a route then reports the two names as a conflict, instead of validation reading one as the other
    #[test]
    fn a_model_inside_another_of_the_same_name_is_not_a_reference() {
        assert_eq!(
            outer::Item::schema(),
            Schema::model(
                "Item",
                [Field::new(
                    "inner",
                    Schema::model("Item", [Field::new("label", Schema::string())])
                )]
            )
        );
    }

    static FAILED_ONCE: AtomicBool = AtomicBool::new(false);

    struct FailsOnce;

    impl Model for FailsOnce {
        fn fields() -> Vec<Field> {
            assert!(FAILED_ONCE.swap(true, Ordering::SeqCst), "first call");
            Vec::new()
        }
    }

    #[test]
    fn a_panic_while_building_fields_leaves_the_model_unmarked() {
        let failed = panic::catch_unwind(FailsOnce::schema);

        assert!(failed.is_err());
        assert_eq!(FailsOnce::schema(), Schema::model("FailsOnce", []));
    }
}
