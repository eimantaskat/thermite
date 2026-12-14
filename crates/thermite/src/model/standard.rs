use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Map;
use thermite_core::{Schema, Value};

use super::{DefaultValue, ToSchema};

impl ToSchema for String {
    fn schema() -> Schema {
        Schema::string()
    }
}

// the usual integer, with no range in the docs
impl ToSchema for i64 {
    fn schema() -> Schema {
        Schema::integer()
    }
}

// the other widths keep to their range, so a validated value always fits
macro_rules! integers {
    ($($integer:ty),* ; $($platform:ty),*) => {
        $(integer!($integer, i128::from(<$integer>::MIN), i128::from(<$integer>::MAX));)*
        // no platform has a pointer wider than 128 bits, so the fallbacks are never used
        $(integer!(
            $platform,
            i128::try_from(<$platform>::MIN).unwrap_or(i128::MIN),
            i128::try_from(<$platform>::MAX).unwrap_or(i128::MAX)
        );)*
    };
}

macro_rules! integer {
    ($integer:ty, $minimum:expr, $maximum:expr) => {
        impl ToSchema for $integer {
            fn schema() -> Schema {
                Schema::integer_between($minimum, $maximum)
            }
        }

        impl DefaultValue for $integer {
            fn default_value() -> Value {
                Value::from(0)
            }
        }
    };
}

integers!(i8, i16, i32, u8, u16, u32, u64; isize, usize);

impl ToSchema for f64 {
    fn schema() -> Schema {
        Schema::number()
    }
}

impl ToSchema for bool {
    fn schema() -> Schema {
        Schema::boolean()
    }
}

impl ToSchema for Value {
    fn schema() -> Schema {
        Schema::any()
    }
}

// null or the inner value, as serde writes and reads an `Option`
impl<T: ToSchema> ToSchema for Option<T> {
    fn schema() -> Schema {
        Schema::nullable(T::schema())
    }
}

impl<T: ToSchema> ToSchema for Vec<T> {
    fn schema() -> Schema {
        Schema::array(T::schema())
    }
}

impl<T: ToSchema, State> ToSchema for HashSet<T, State> {
    fn schema() -> Schema {
        Schema::set(T::schema())
    }
}

impl<T: ToSchema> ToSchema for BTreeSet<T> {
    fn schema() -> Schema {
        Schema::set(T::schema())
    }
}

// JSON keys are text, so a map's keys are strings
impl<T: ToSchema, State> ToSchema for HashMap<String, T, State> {
    fn schema() -> Schema {
        Schema::map(T::schema())
    }
}

impl<T: ToSchema> ToSchema for BTreeMap<String, T> {
    fn schema() -> Schema {
        Schema::map(T::schema())
    }
}

impl DefaultValue for String {
    fn default_value() -> Value {
        Value::from("")
    }
}

impl DefaultValue for i64 {
    fn default_value() -> Value {
        Value::from(0)
    }
}

impl DefaultValue for f64 {
    fn default_value() -> Value {
        Value::from(0.0)
    }
}

impl DefaultValue for bool {
    fn default_value() -> Value {
        Value::from(false)
    }
}

// empty whatever the items are, so a list of files, which have no JSON value, takes it too
impl<T> DefaultValue for Vec<T> {
    fn default_value() -> Value {
        Value::Array(Vec::new())
    }
}

impl<T, State> DefaultValue for HashSet<T, State> {
    fn default_value() -> Value {
        Value::Array(Vec::new())
    }
}

impl<T> DefaultValue for BTreeSet<T> {
    fn default_value() -> Value {
        Value::Array(Vec::new())
    }
}

impl<T, State> DefaultValue for HashMap<String, T, State> {
    fn default_value() -> Value {
        Value::Object(Map::new())
    }
}

impl<T> DefaultValue for BTreeMap<String, T> {
    fn default_value() -> Value {
        Value::Object(Map::new())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn maps_rust_types_to_schemas() {
        assert_eq!(String::schema(), Schema::string());
        assert_eq!(i64::schema(), Schema::integer());
        assert_eq!(f64::schema(), Schema::number());
        assert_eq!(bool::schema(), Schema::boolean());
        assert_eq!(Value::schema(), Schema::any());
        assert_eq!(
            Vec::<Vec<bool>>::schema(),
            Schema::array(Schema::array(Schema::boolean()))
        );
    }

    #[test]
    fn keeps_each_integer_width_to_its_range() {
        assert_eq!(u8::schema(), Schema::integer_between(0, 255));
        assert_eq!(i8::schema(), Schema::integer_between(-128, 127));
        assert_eq!(i16::schema(), Schema::integer_between(-32_768, 32_767));
        assert_eq!(u16::schema(), Schema::integer_between(0, 65_535));
        assert_eq!(
            i32::schema(),
            Schema::integer_between(i32::MIN.into(), i32::MAX.into())
        );
        assert_eq!(u32::schema(), Schema::integer_between(0, u32::MAX.into()));
        assert_eq!(u64::schema(), Schema::integer_between(0, u64::MAX.into()));
        assert_eq!(
            usize::schema(),
            Schema::integer_between(0, i128::try_from(usize::MAX).unwrap())
        );
        assert_eq!(
            isize::schema(),
            Schema::integer_between(
                i128::try_from(isize::MIN).unwrap(),
                i128::try_from(isize::MAX).unwrap()
            )
        );
        for default in [
            u8::default_value(),
            i8::default_value(),
            i16::default_value(),
            u16::default_value(),
            i32::default_value(),
            u32::default_value(),
            u64::default_value(),
            usize::default_value(),
            isize::default_value(),
        ] {
            assert_eq!(default, Value::from(0));
        }
    }

    #[test]
    fn an_option_is_null_or_the_inner_schema() {
        assert_eq!(
            Option::<u8>::schema(),
            Schema::nullable(Schema::integer_between(0, 255))
        );
        assert_eq!(
            Vec::<Option<String>>::schema(),
            Schema::array(Schema::nullable(Schema::string()))
        );
        assert_eq!(Option::<Option<bool>>::schema(), Option::<bool>::schema());
    }

    #[test]
    fn maps_sets_and_maps_to_their_schemas() {
        assert_eq!(HashSet::<u8>::schema(), Schema::set(u8::schema()));
        assert_eq!(BTreeSet::<String>::schema(), Schema::set(Schema::string()));
        assert_eq!(
            HashMap::<String, f64>::schema(),
            Schema::map(Schema::number())
        );
        assert_eq!(
            BTreeMap::<String, Vec<bool>>::schema(),
            Schema::map(Schema::array(Schema::boolean()))
        );
        assert_eq!(HashSet::<u8>::default_value(), Value::Array(Vec::new()));
        assert_eq!(BTreeSet::<u8>::default_value(), Value::Array(Vec::new()));
        assert_eq!(
            HashMap::<String, u8>::default_value(),
            Value::Object(Map::new())
        );
        assert_eq!(
            BTreeMap::<String, u8>::default_value(),
            Value::Object(Map::new())
        );
    }
}
