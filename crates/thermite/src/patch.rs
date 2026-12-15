use serde::de::{Deserialize, Deserializer};
use serde::ser::{Error, Serialize, Serializer};

const MISSING_NOT_SKIPPED: &str = "a `Patch::Missing` field has no value to write; skip it with \
     `#[serde(skip_serializing_if = \"Patch::is_missing\")]`";

/// A model field of a partial update, which tells a field left out from one set to null and
/// from one given a value.
///
/// `#[derive(Model)]` reads a field typed `Patch<T>` as one that may be left out or null, whose
/// value is validated as a `T` with the field's constraints, and which the docs show as not
/// required and nullable. The field needs `#[serde(default)]`, so that a field left out reads as
/// [`Missing`](Self::Missing): serde reads a missing field and null alike otherwise. It is only
/// for a model's field: inside a `Vec`, a map or `Json<...>` it has no schema and doesn't compile.
///
/// Only a JSON body tells the three apart, so a route reading a model with a `Patch` field from
/// the query, headers, cookies or a form, or sending one as its response, is refused when it is
/// added. A client building the body with serde skips the fields it leaves out with
/// `#[serde(skip_serializing_if = "Patch::is_missing")]`; writing a `Missing` field fails
/// otherwise, instead of sending null.
///
/// ```
/// use serde::Deserialize;
/// use thermite::{Model, Patch};
///
/// #[derive(Deserialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct ItemChange {
///     #[serde(default)]
///     #[model(max_length = 300)]
///     description: Patch<String>,
/// }
///
/// let mut description = Some("A bolt".to_owned());
/// let change = ItemChange { description: Patch::Null };
/// change.description.apply_to(&mut description);
/// assert_eq!(description, None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Patch<T> {
    /// The field was left out: the value it stands for stays as it is.
    #[default]
    Missing,
    /// The field was null: the value it stands for is cleared.
    Null,
    /// The field held a value.
    Value(T),
}

impl<T> Patch<T> {
    /// Whether the field was left out.
    #[must_use]
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// A `Patch` of a reference to the value, leaving this one in place.
    #[must_use]
    pub fn as_ref(&self) -> Patch<&T> {
        match self {
            Self::Missing => Patch::Missing,
            Self::Null => Patch::Null,
            Self::Value(value) => Patch::Value(value),
        }
    }

    /// The field as an `Option` of an `Option`: `None` when left out, `Some(None)` when null.
    #[must_use]
    pub fn into_option(self) -> Option<Option<T>> {
        match self {
            Self::Missing => None,
            Self::Null => Some(None),
            Self::Value(value) => Some(Some(value)),
        }
    }

    /// Applies the field to the value it stands for: left out leaves `target` as it is, null
    /// clears it, and a value replaces it.
    pub fn apply_to(self, target: &mut Option<T>) {
        if let Some(value) = self.into_option() {
            *target = value;
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|value| value.map_or(Self::Null, Self::Value))
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Missing => Err(S::Error::custom(MISSING_NOT_SKIPPED)),
            Self::Null => serializer.serialize_none(),
            Self::Value(value) => serializer.serialize_some(value),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Change {
        #[serde(default, skip_serializing_if = "Patch::is_missing")]
        count: Patch<i64>,
    }

    #[derive(Serialize)]
    struct NotSkipped {
        count: Patch<i64>,
    }

    #[test]
    fn reads_a_field_left_out_null_or_a_value() {
        let read = |body| serde_json::from_value::<Change>(body).unwrap().count;

        assert_eq!(read(json!({})), Patch::Missing);
        assert_eq!(read(json!({"count": null})), Patch::Null);
        assert_eq!(read(json!({"count": 3})), Patch::Value(3));
    }

    #[test]
    fn writes_null_or_the_value_and_skips_a_field_left_out() {
        let written = |count| serde_json::to_value(Change { count }).unwrap();

        assert_eq!(written(Patch::Missing), json!({}));
        assert_eq!(written(Patch::Null), json!({"count": null}));
        assert_eq!(written(Patch::Value(3)), json!({"count": 3}));
    }

    #[test]
    fn refuses_to_write_a_field_left_out_that_is_not_skipped() {
        let error = serde_json::to_value(NotSkipped {
            count: Patch::Missing,
        })
        .unwrap_err();

        assert_eq!(error.to_string(), MISSING_NOT_SKIPPED);
    }

    #[test]
    fn applies_only_a_field_that_was_sent() {
        let applied = |patch: Patch<i64>| {
            let mut target = Some(1);
            patch.apply_to(&mut target);
            target
        };

        assert_eq!(applied(Patch::Missing), Some(1));
        assert_eq!(applied(Patch::Null), None);
        assert_eq!(applied(Patch::Value(2)), Some(2));
    }

    #[test]
    fn converts_to_an_option_of_an_option_and_borrows() {
        assert_eq!(Patch::<i64>::Missing.into_option(), None);
        assert_eq!(Patch::<i64>::Null.into_option(), Some(None));
        assert_eq!(Patch::Value(2).into_option(), Some(Some(2)));
        assert_eq!(Patch::Value(2).as_ref(), Patch::Value(&2));
        assert_eq!(Patch::<i64>::Null.as_ref(), Patch::Null);
        assert_eq!(Patch::<i64>::Missing.as_ref(), Patch::Missing);
        assert_eq!(Patch::<i64>::default(), Patch::Missing);
        assert!(Patch::<i64>::Missing.is_missing());
        assert!(!Patch::<i64>::Null.is_missing());
    }

    fn patches() -> impl Strategy<Value = Patch<String>> {
        prop_oneof![
            Just(Patch::Missing),
            Just(Patch::Null),
            any::<String>().prop_map(Patch::Value),
        ]
    }

    proptest! {
        #[test]
        fn a_change_written_with_skipping_reads_back_the_same(count in patches()) {
            #[derive(Debug, PartialEq, Serialize, Deserialize)]
            struct Text {
                #[serde(default, skip_serializing_if = "Patch::is_missing")]
                count: Patch<String>,
            }

            let change = Text { count };
            let written = serde_json::to_string(&change).unwrap();

            prop_assert_eq!(serde_json::from_str::<Text>(&written).unwrap(), change);
        }
    }
}
