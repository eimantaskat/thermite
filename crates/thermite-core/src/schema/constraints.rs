use std::cmp::Ordering;

#[cfg(feature = "openapi")]
use serde_json::Value;
use serde_json::json;

#[cfg(feature = "openapi")]
use super::IntegerRange;
use super::coerce::Refusal;
#[cfg(feature = "openapi")]
use super::json_schema::JsonSchema;
use super::pattern::Pattern;
use super::{Kind, UnknownFields, json_integer};
use crate::validation::ErrorKind;

// pydantic's tolerance for a float being a multiple of the divisor
const MULTIPLE_TOLERANCE: f64 = 1e-9;

/// A limit or divisor of a numeric constraint, an integer or a float, as pydantic's `gt=` takes either.
///
/// It comes from any integer type up to 64 bits, `f32` or `f64`, so `0`, `-1` and `0.5` all
/// convert into one.
#[derive(Debug, Clone, Copy)]
pub struct Limit(LimitValue);

#[derive(Debug, Clone, Copy)]
enum LimitValue {
    Integer(i128),
    Float(f64),
}

macro_rules! limit_from_integers {
    ($($integer:ty),*) => {$(
        impl From<$integer> for Limit {
            fn from(limit: $integer) -> Self {
                Self(LimitValue::Integer(i128::from(limit)))
            }
        }
    )*};
}

limit_from_integers!(i8, i16, i32, i64, u8, u16, u32, u64);

impl From<f64> for Limit {
    fn from(limit: f64) -> Self {
        Self(LimitValue::Float(limit))
    }
}

impl From<f32> for Limit {
    fn from(limit: f32) -> Self {
        Self(LimitValue::Float(f64::from(limit)))
    }
}

// floats compare by their bits, so that equality is total and two schemas built alike are equal
impl PartialEq for Limit {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (LimitValue::Integer(left), LimitValue::Integer(right)) => left == right,
            (LimitValue::Float(left), LimitValue::Float(right)) => {
                left.to_bits() == right.to_bits()
            }
            _ => false,
        }
    }
}

impl Eq for Limit {}

// a whole float within this range converts to an integer exactly
const WHOLE_FLOAT_RANGE: f64 = 18_446_744_073_709_551_616.0;

impl Limit {
    // like pydantic, a whole float such as `1.0` limits an integer as the integer it equals
    fn as_integer(self) -> Option<i128> {
        match self.0 {
            LimitValue::Integer(integer) => Some(integer),
            LimitValue::Float(float) if float.fract() == 0.0 && float.abs() < WHOLE_FLOAT_RANGE => {
                #[allow(clippy::cast_possible_truncation)] // whole, and within the range above
                Some(float as i128)
            }
            LimitValue::Float(_) => None,
        }
    }

    fn as_float(self) -> f64 {
        match self.0 {
            #[allow(clippy::cast_precision_loss)]
            // pydantic compares a number to its limit as a float too
            LimitValue::Integer(integer) => integer as f64,
            LimitValue::Float(float) => float,
        }
    }

    #[cfg(feature = "openapi")]
    // as given, the way pydantic shows a limit in the docs
    fn to_json(self) -> Value {
        match self.0 {
            LimitValue::Integer(integer) => json_integer(integer),
            LimitValue::Float(float) => Value::from(float),
        }
    }

    fn is_finite(self) -> bool {
        match self.0 {
            LimitValue::Integer(_) => true,
            LimitValue::Float(float) => float.is_finite(),
        }
    }
}

// pydantic's `Field` constraints, each applying to some kinds of schema only
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Constraints {
    pub(super) greater_than: Option<Limit>,
    pub(super) greater_than_or_equal: Option<Limit>,
    pub(super) less_than: Option<Limit>,
    pub(super) less_than_or_equal: Option<Limit>,
    pub(super) multiple_of: Option<Limit>,
    pub(super) min_length: Option<usize>,
    pub(super) max_length: Option<usize>,
    pub(super) pattern: Option<Pattern>,
    pub(super) unknown_fields: Option<UnknownFields>,
    // `into_password` called on a schema that is not a string, refused when the route is added
    pub(super) misplaced_password: bool,
}

impl Constraints {
    // all but a forbidding of unknown fields that the decoder refuses too
    pub(super) fn need_validation(&self) -> bool {
        let Self {
            greater_than,
            greater_than_or_equal,
            less_than,
            less_than_or_equal,
            multiple_of,
            min_length,
            max_length,
            pattern,
            unknown_fields,
            misplaced_password: _,
        } = self;
        greater_than.is_some()
            || greater_than_or_equal.is_some()
            || less_than.is_some()
            || less_than_or_equal.is_some()
            || multiple_of.is_some()
            || min_length.is_some()
            || max_length.is_some()
            || pattern.is_some()
            || !matches!(unknown_fields, None | Some(UnknownFields::DecoderForbids))
    }
}

// one of the four comparisons: its limit, its error, its key in the context, and what passes
type Bound = (Option<Limit>, ErrorKind, &'static str, fn(Ordering) -> bool);

// a constraint that cannot be used as given, found when the route is added
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConstraintProblem {
    constraint: &'static str,
    issue: String,
}

impl ConstraintProblem {
    fn new(constraint: &'static str, issue: impl Into<String>) -> Self {
        Self {
            constraint,
            issue: issue.into(),
        }
    }

    pub(super) fn describe(&self, field: Option<&str>) -> String {
        let Self { constraint, issue } = self;
        match field {
            Some(field) => format!("`{constraint}` of `{field}` {issue}"),
            None => format!("`{constraint}` {issue}"),
        }
    }
}

impl Constraints {
    // pydantic's order, stopping at the first that fails: le, lt, ge, then gt
    fn bounds(&self) -> [Bound; 4] {
        [
            (
                self.less_than_or_equal,
                ErrorKind::LessThanEqual,
                "le",
                Ordering::is_le,
            ),
            (self.less_than, ErrorKind::LessThan, "lt", Ordering::is_lt),
            (
                self.greater_than_or_equal,
                ErrorKind::GreaterThanEqual,
                "ge",
                Ordering::is_ge,
            ),
            (
                self.greater_than,
                ErrorKind::GreaterThan,
                "gt",
                Ordering::is_gt,
            ),
        ]
    }

    pub(super) fn problem(&self, kind: &Kind) -> Option<ConstraintProblem> {
        if matches!(kind, Kind::Nullable(_)) {
            return self.first_set().map(|name| {
                ConstraintProblem::new(name, "applies to the schema inside a nullable one")
            });
        }
        let numeric = matches!(kind, Kind::Integer(_) | Kind::Number);
        let numeric_limits = self
            .bounds()
            .map(|(limit, _, name, _)| (name, limit))
            .into_iter()
            .chain([("multiple_of", self.multiple_of)]);
        for (name, limit) in numeric_limits {
            let Some(limit) = limit else { continue };
            if !numeric {
                return Some(ConstraintProblem::new(
                    name,
                    "applies only to integers and numbers",
                ));
            }
            if !limit.is_finite() {
                return Some(ConstraintProblem::new(name, "must be a finite number"));
            }
            if matches!(kind, Kind::Integer(_)) && limit.as_integer().is_none() {
                return Some(ConstraintProblem::new(
                    name,
                    "must be a whole number on an integer",
                ));
            }
        }
        if self
            .multiple_of
            .is_some_and(|divisor| divisor.as_float() <= 0.0)
        {
            return Some(ConstraintProblem::new(
                "multiple_of",
                "must be greater than 0",
            ));
        }
        let sized = matches!(
            kind,
            Kind::String(_) | Kind::Array(_) | Kind::Set(_) | Kind::Map(_)
        );
        for (name, length) in [
            ("min_length", self.min_length),
            ("max_length", self.max_length),
        ] {
            if length.is_some() && !sized {
                return Some(ConstraintProblem::new(
                    name,
                    "applies only to strings, lists, sets and maps",
                ));
            }
        }
        if self.unknown_fields.is_some() && !matches!(kind, Kind::Object { .. }) {
            return Some(ConstraintProblem::new(
                "unknown_fields",
                "applies only to objects and models",
            ));
        }
        if self.misplaced_password {
            return Some(ConstraintProblem::new(
                "password",
                "applies only to strings",
            ));
        }
        match &self.pattern {
            Some(_) if !matches!(kind, Kind::String(_)) => {
                Some(ConstraintProblem::new("pattern", "applies only to strings"))
            }
            Some(pattern) => pattern
                .problem()
                .map(|issue| ConstraintProblem::new("pattern", issue)),
            None => None,
        }
    }

    fn first_set(&self) -> Option<&'static str> {
        let Self {
            greater_than,
            greater_than_or_equal,
            less_than,
            less_than_or_equal,
            multiple_of,
            min_length,
            max_length,
            pattern,
            unknown_fields,
            misplaced_password,
        } = self;
        [
            ("gt", greater_than.is_some()),
            ("ge", greater_than_or_equal.is_some()),
            ("lt", less_than.is_some()),
            ("le", less_than_or_equal.is_some()),
            ("multiple_of", multiple_of.is_some()),
            ("min_length", min_length.is_some()),
            ("max_length", max_length.is_some()),
            ("pattern", pattern.is_some()),
            ("unknown_fields", unknown_fields.is_some()),
            ("password", *misplaced_password),
        ]
        .into_iter()
        .find_map(|(name, set)| set.then_some(name))
    }

    pub(super) fn check_integer(&self, integer: i128) -> Result<(), Refusal> {
        if let Some(divisor) = self.multiple_of.and_then(Limit::as_integer)
            && integer.checked_rem(divisor).is_some_and(|rest| rest != 0)
        {
            return Err(Refusal::with_context(
                ErrorKind::MultipleOf,
                json!({ "multiple_of": json_integer(divisor) }),
            ));
        }
        for (limit, kind, key, passes) in self.bounds() {
            if let Some(limit) = limit.and_then(Limit::as_integer)
                && !passes(integer.cmp(&limit))
            {
                return Err(Refusal::with_context(
                    kind,
                    json!({ key: json_integer(limit) }),
                ));
            }
        }
        Ok(())
    }

    // like pydantic, a number's limits are floats, so `ge=2` reports `{"ge": 2.0}`
    pub(super) fn check_number(&self, number: f64) -> Result<(), Refusal> {
        if let Some(divisor) = self.multiple_of.map(Limit::as_float) {
            let nearest = (number / divisor).round() * divisor;
            if (number - nearest).abs() > MULTIPLE_TOLERANCE {
                return Err(Refusal::with_context(
                    ErrorKind::MultipleOf,
                    json!({ "multiple_of": divisor }),
                ));
            }
        }
        for (limit, kind, key, passes) in self.bounds() {
            if let Some(limit) = limit.map(Limit::as_float)
                && !number.partial_cmp(&limit).is_some_and(passes)
            {
                return Err(Refusal::with_context(kind, json!({ key: limit })));
            }
        }
        Ok(())
    }

    pub(super) fn check_string(&self, text: &str) -> Result<(), Refusal> {
        if self.min_length.is_some() || self.max_length.is_some() {
            let length = text.chars().count();
            if let Some(minimum) = self.min_length
                && length < minimum
            {
                return Err(Refusal::with_context(
                    ErrorKind::StringTooShort,
                    json!({ "min_length": minimum }),
                ));
            }
            if let Some(maximum) = self.max_length
                && length > maximum
            {
                return Err(Refusal::with_context(
                    ErrorKind::StringTooLong,
                    json!({ "max_length": maximum }),
                ));
            }
        }
        if let Some(pattern) = &self.pattern
            && pattern.refuses(text)
        {
            return Err(Refusal::with_context(
                ErrorKind::StringPatternMismatch,
                json!({ "pattern": pattern.source() }),
            ));
        }
        Ok(())
    }

    #[cfg(feature = "openapi")]
    pub(super) fn describe(&self, kind: &Kind, schema: &mut JsonSchema) {
        let range = match kind {
            Kind::Integer(range) => *range,
            _ => None,
        };
        let numeric = [
            ("exclusiveMinimum", self.greater_than, None),
            (
                "minimum",
                self.greater_than_or_equal,
                range.map(|IntegerRange { minimum, .. }| (minimum, Ordering::is_ge as fn(_) -> _)),
            ),
            ("exclusiveMaximum", self.less_than, None),
            (
                "maximum",
                self.less_than_or_equal,
                range.map(|IntegerRange { maximum, .. }| (maximum, Ordering::is_le as fn(_) -> _)),
            ),
            ("multipleOf", self.multiple_of, None),
        ];
        for (key, limit, own) in numeric {
            let Some(limit) = limit else { continue };
            // a type's own range is kept where it is the stricter of the two
            let stricter = match (own, limit.as_integer()) {
                (Some((own, at_least_as_strict)), Some(limit)) => {
                    at_least_as_strict(limit.cmp(&own))
                }
                _ => true,
            };
            if stricter {
                schema.insert(key.to_owned(), limit.to_json());
            }
        }
        let (minimum_key, maximum_key) = match kind {
            Kind::String(_) => ("minLength", "maxLength"),
            Kind::Map(_) => ("minProperties", "maxProperties"),
            _ => ("minItems", "maxItems"),
        };
        if let Some(minimum) = self.min_length {
            schema.insert(minimum_key.to_owned(), minimum.into());
        }
        if let Some(maximum) = self.max_length {
            schema.insert(maximum_key.to_owned(), maximum.into());
        }
        if let Some(pattern) = &self.pattern {
            schema.insert("pattern".to_owned(), pattern.source().into());
        }
    }
}

// a list, set or map with fewer items than `min_length`, as pydantic reports it
pub(super) fn too_short(collection: &'static str, minimum: usize, actual: usize) -> Refusal {
    Refusal::with_context(
        ErrorKind::TooShort,
        json!({ "field_type": collection, "min_length": minimum, "actual_length": actual }),
    )
}

// `actual` is None where pydantic stops counting once the limit is passed, as for sets and maps
pub(super) fn too_long(collection: &'static str, maximum: usize, actual: Option<usize>) -> Refusal {
    Refusal::with_context(
        ErrorKind::TooLong,
        json!({ "field_type": collection, "max_length": maximum, "actual_length": actual }),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;
    use serde_json::Value;

    use super::*;
    #[cfg(feature = "openapi")]
    use crate::schema::Components;
    use crate::schema::coerce::Validated;
    use crate::schema::{Field, Schema, Source};
    use crate::validation::{ErrorReport, Location, ValidationError};

    // as a form body is read, so a number can be written as text
    fn check(schema: &Schema, value: Value) -> Validated {
        schema.validate(
            value,
            Source::Text,
            &Location::root("body"),
            &ErrorReport::unlimited(),
        )
    }

    fn refused(kind: ErrorKind, context: Value, input: Value) -> Validated {
        Err(vec![
            ValidationError::at(kind, json!(["body"]), input).with_context(context),
        ])
    }

    fn item_failed(kind: ErrorKind, location: Value, input: Value) -> Validated {
        Err(vec![ValidationError::at(kind, location, input)])
    }

    #[cfg(feature = "openapi")]
    fn document(schema: &Schema) -> Value {
        Value::Object(schema.json_schema(&mut Components::default()).unwrap())
    }

    #[test]
    fn checks_an_integer_in_the_order_pydantic_does() {
        let integer = Schema::integer()
            .greater_than(1)
            .greater_than_or_equal(2)
            .less_than(10)
            .less_than_or_equal(9)
            .multiple_of(3);
        let cases = [
            (json!(0), ErrorKind::GreaterThanEqual, json!({"ge": 2})),
            (json!(1), ErrorKind::MultipleOf, json!({"multiple_of": 3})),
            (json!("4"), ErrorKind::MultipleOf, json!({"multiple_of": 3})),
            (json!(12), ErrorKind::LessThanEqual, json!({"le": 9})),
        ];

        for (input, kind, context) in cases {
            assert_eq!(
                check(&integer, input.clone()),
                refused(kind, context, input.clone()),
                "{input}"
            );
        }
        assert_eq!(check(&integer, json!("6")), Ok(json!(6)));
    }

    #[test]
    fn reports_each_comparison_of_an_integer_with_its_own_error() {
        let cases = [
            (
                Schema::integer().greater_than(0),
                ErrorKind::GreaterThan,
                json!({"gt": 0}),
            ),
            (
                Schema::integer().less_than(0),
                ErrorKind::LessThan,
                json!({"lt": 0}),
            ),
        ];

        for (schema, kind, context) in cases {
            assert_eq!(check(&schema, json!(0)), refused(kind, context, json!(0)));
        }
        assert_eq!(
            check(&Schema::integer().multiple_of(5), json!(-10)),
            Ok(json!(-10))
        );
    }

    #[test]
    fn checks_the_constraints_before_the_range_of_the_type() {
        let percent = Schema::integer_between(0, 255).less_than_or_equal(100);
        let small = Schema::integer().less_than_or_equal(10);

        assert_eq!(
            check(&percent, json!(300)),
            refused(ErrorKind::LessThanEqual, json!({"le": 100}), json!(300))
        );
        assert_eq!(
            check(&percent, json!(-1)),
            refused(ErrorKind::GreaterThanEqual, json!({"ge": 0}), json!(-1))
        );
        // past i64, which an unconstrained integer reports as too large to parse
        assert_eq!(
            check(&small, json!(u64::MAX)),
            refused(ErrorKind::LessThanEqual, json!({"le": 10}), json!(u64::MAX))
        );
    }

    #[test]
    fn limits_an_integer_by_a_whole_float_as_the_integer_it_equals() {
        let integer = Schema::integer().greater_than_or_equal(1.0);

        assert_eq!(
            check(&integer, json!(0)),
            refused(ErrorKind::GreaterThanEqual, json!({"ge": 1}), json!(0))
        );
        #[cfg(feature = "openapi")]
        assert_eq!(
            document(&integer),
            json!({"minimum": 1.0, "type": "integer"})
        );
    }

    #[test]
    fn checks_a_number_against_float_limits() {
        let number = Schema::number()
            .greater_than(0)
            .less_than_or_equal(10.5)
            .multiple_of(0.5);
        let cases = [
            (json!(0), ErrorKind::GreaterThan, json!({"gt": 0.0})),
            (json!("0"), ErrorKind::GreaterThan, json!({"gt": 0.0})),
            (json!(11), ErrorKind::LessThanEqual, json!({"le": 10.5})),
            (
                json!(0.3),
                ErrorKind::MultipleOf,
                json!({"multiple_of": 0.5}),
            ),
        ];

        for (input, kind, context) in cases {
            assert_eq!(
                check(&number, input.clone()),
                refused(kind, context, input.clone()),
                "{input}"
            );
        }
        assert_eq!(check(&number, json!(1)), Ok(json!(1.0)));
        assert_eq!(
            check(&Schema::number().less_than(5_f32), json!(5)),
            refused(ErrorKind::LessThan, json!({"lt": 5.0}), json!(5))
        );
    }

    #[test]
    fn a_number_within_a_billionth_of_a_multiple_is_one() {
        let tenths = Schema::number().multiple_of(0.1);
        let threes = Schema::number().multiple_of(3);

        for multiple in [0.3, -0.3, 0.7, 1e-12] {
            assert!(check(&tenths, json!(multiple)).is_ok(), "{multiple}");
        }
        assert_eq!(
            check(&threes, json!(9.000_000_001)),
            refused(
                ErrorKind::MultipleOf,
                json!({"multiple_of": 3.0}),
                json!(9.000_000_001)
            )
        );
    }

    #[cfg(feature = "regex")]
    #[test]
    fn measures_a_string_in_characters_then_matches_its_pattern() {
        let word = Schema::string()
            .min_length(2)
            .max_length(4)
            .pattern("^[a-z]+$");
        let cases = [
            (
                json!("a"),
                ErrorKind::StringTooShort,
                json!({"min_length": 2}),
            ),
            (
                json!("abcde"),
                ErrorKind::StringTooLong,
                json!({"max_length": 4}),
            ),
            (
                json!("\u{e9}\u{e9}\u{e9}"),
                ErrorKind::StringPatternMismatch,
                json!({"pattern": "^[a-z]+$"}),
            ),
        ];

        for (input, kind, context) in cases {
            assert_eq!(
                check(&word, input.clone()),
                refused(kind, context, input.clone()),
                "{input}"
            );
        }
        assert_eq!(check(&word, json!("ab")), Ok(json!("ab")));
        assert!(check(&Schema::string().max_length(1), json!("\u{1f44d}")).is_ok());
    }

    #[cfg(feature = "regex")]
    #[test]
    fn searches_for_a_pattern_anywhere_with_unicode_classes() {
        assert!(check(&Schema::string().pattern("b"), json!("abc")).is_ok());
        assert!(check(&Schema::string().pattern(r"^\d+$"), json!("\u{661}\u{662}")).is_ok());
    }

    #[test]
    fn an_exact_string_fails_as_the_pattern_it_documents() {
        let grant_type = Schema::string().exact("password");

        assert_eq!(
            check(&grant_type, json!("passwords")),
            refused(
                ErrorKind::StringPatternMismatch,
                json!({"pattern": "^password$"}),
                json!("passwords")
            )
        );
        assert_eq!(check(&grant_type, json!("password")), Ok(json!("password")));
        assert_eq!(grant_type.invalid_constraint(None), None);
        assert_eq!(
            Schema::array(Schema::string())
                .exact("a")
                .invalid_constraint(None)
                .as_deref(),
            Some("`pattern` applies only to strings")
        );
    }

    #[test]
    fn a_string_becomes_a_password_with_its_constraints_and_nothing_else_does() {
        let secret = Schema::string().min_length(8).into_password();

        assert_eq!(secret, Schema::password().min_length(8));
        assert_eq!(Schema::password().into_password(), Schema::password());
        assert_eq!(
            Schema::nullable(Schema::string()).into_password(),
            Schema::nullable(Schema::password())
        );
        assert_eq!(secret.invalid_constraint(None), None);
        assert!(check(&secret, json!("short")).is_err());
        assert_eq!(
            check(&secret, json!("long enough")),
            Ok(json!("long enough"))
        );
        for other in [
            Schema::integer(),
            Schema::array(Schema::string()),
            Schema::model("Login", []),
        ] {
            assert_eq!(
                other
                    .into_password()
                    .invalid_constraint(Some("secret"))
                    .as_deref(),
                Some("`password` of `secret` applies only to strings")
            );
        }
    }

    #[test]
    fn a_list_too_long_fails_before_its_items_and_one_too_short_after() {
        let pair = Schema::array(Schema::integer()).min_length(2).max_length(3);

        assert_eq!(
            check(&pair, json!(["a", 1, 2, 3])),
            refused(
                ErrorKind::TooLong,
                json!({"field_type": "List", "max_length": 3, "actual_length": 4}),
                json!(["a", 1, 2, 3])
            )
        );
        assert_eq!(
            check(&pair, json!(["1"])),
            refused(
                ErrorKind::TooShort,
                json!({"field_type": "List", "min_length": 2, "actual_length": 1}),
                json!(["1"])
            )
        );
        assert_eq!(
            check(&pair, json!(["a"])),
            item_failed(ErrorKind::IntParsing, json!(["body", 0]), json!("a"))
        );
        assert_eq!(check(&pair, json!(["1", 2])), Ok(json!([1, 2])));
    }

    #[test]
    fn a_set_counts_each_validated_item_once() {
        let pair = Schema::set(Schema::integer()).min_length(2);
        let at_most_two = Schema::set(Schema::integer()).max_length(2);

        assert_eq!(
            check(&pair, json!([1, "1"])),
            refused(
                ErrorKind::TooShort,
                json!({"field_type": "Set", "min_length": 2, "actual_length": 1}),
                json!([1, "1"])
            )
        );
        assert_eq!(check(&at_most_two, json!([1, 1, 2])), Ok(json!([1, 1, 2])));
        assert_eq!(
            check(&pair, json!(["a", 1])),
            item_failed(ErrorKind::IntParsing, json!(["body", 0]), json!("a"))
        );
    }

    #[test]
    fn a_set_past_its_limit_reports_only_that() {
        let set = Schema::set(Schema::integer()).max_length(2);

        assert_eq!(
            check(&set, json!(["a", 1, 2, 3])),
            refused(
                ErrorKind::TooLong,
                json!({"field_type": "Set", "max_length": 2, "actual_length": null}),
                json!(["a", 1, 2, 3])
            )
        );
    }

    #[test]
    // as pydantic 2.14.2 answers; 2.12 checked a map's values first and reported its length
    fn a_map_counts_the_values_that_pass_and_past_its_limit_reports_only_that() {
        let at_most_one = Schema::map(Schema::integer()).max_length(1);
        let at_least_three = Schema::map(Schema::integer()).min_length(3);

        assert_eq!(
            check(&at_most_one, json!({"a": "x", "b": 2, "c": 3})),
            refused(
                ErrorKind::TooLong,
                json!({"field_type": "Dictionary", "max_length": 1, "actual_length": null}),
                json!({"a": "x", "b": 2, "c": 3})
            )
        );
        // a value that fails is not counted
        assert_eq!(
            check(&at_most_one, json!({"a": "x", "b": 2})),
            item_failed(ErrorKind::IntParsing, json!(["body", "a"]), json!("x"))
        );
        assert_eq!(
            check(&at_least_three, json!({"a": "1", "b": "2"})),
            refused(
                ErrorKind::TooShort,
                json!({"field_type": "Dictionary", "min_length": 3, "actual_length": 2}),
                json!({"a": "1", "b": "2"})
            )
        );
        assert_eq!(
            check(&at_least_three, json!({"a": "x"})),
            item_failed(ErrorKind::IntParsing, json!(["body", "a"]), json!("x"))
        );
        assert_eq!(
            check(
                &Schema::map(Schema::integer()).min_length(2),
                json!({"a": "1", "b": 2})
            ),
            Ok(json!({"a": 1, "b": 2}))
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_each_constraint_under_its_json_schema_key() {
        let cases = [
            (
                Schema::integer()
                    .greater_than(1)
                    .greater_than_or_equal(2)
                    .less_than(10)
                    .less_than_or_equal(9)
                    .multiple_of(3),
                json!({
                    "exclusiveMaximum": 10,
                    "exclusiveMinimum": 1,
                    "maximum": 9,
                    "minimum": 2,
                    "multipleOf": 3,
                    "type": "integer"
                }),
            ),
            (
                Schema::number().greater_than(0).less_than_or_equal(10.5),
                json!({"exclusiveMinimum": 0, "maximum": 10.5, "type": "number"}),
            ),
            (
                Schema::string()
                    .min_length(2)
                    .max_length(4)
                    .pattern("^[a-z]+$"),
                json!({"maxLength": 4, "minLength": 2, "pattern": "^[a-z]+$", "type": "string"}),
            ),
            (
                Schema::set(Schema::integer()).min_length(2).max_length(3),
                json!({
                    "items": {"type": "integer"},
                    "maxItems": 3,
                    "minItems": 2,
                    "type": "array",
                    "uniqueItems": true
                }),
            ),
            (
                Schema::map(Schema::integer()).min_length(2).max_length(5),
                json!({
                    "additionalProperties": {"type": "integer"},
                    "maxProperties": 5,
                    "minProperties": 2,
                    "type": "object"
                }),
            ),
        ];

        for (schema, expected) in cases {
            assert_eq!(document(&schema), expected);
        }
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_the_stricter_of_a_limit_and_the_range_of_the_type() {
        let stricter = Schema::integer_between(0, 255)
            .greater_than_or_equal(1)
            .less_than_or_equal(100);
        let looser = Schema::integer_between(0, 255)
            .greater_than_or_equal(-5)
            .less_than_or_equal(1000);

        assert_eq!(
            document(&stricter),
            json!({"maximum": 100, "minimum": 1, "type": "integer"})
        );
        assert_eq!(
            document(&looser),
            json!({"maximum": 255, "minimum": 0, "type": "integer"})
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_the_constraints_inside_a_nullable_schema() {
        let schema = Schema::nullable(Schema::string().max_length(3));

        assert_eq!(
            document(&schema),
            json!({"anyOf": [{"maxLength": 3, "type": "string"}, {"type": "null"}]})
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn documents_the_constraints_of_an_optional_field_on_its_value() {
        let field = Field::new("description", Schema::string().max_length(3)).optional();

        let schema = field.json_schema(&mut Components::default()).unwrap();

        assert_eq!(
            Value::Object(schema),
            json!({
                "anyOf": [{"maxLength": 3, "type": "string"}, {"type": "null"}],
                "title": "Description"
            })
        );
    }

    #[test]
    fn refuses_constraints_that_do_not_apply_or_cannot_be_met() {
        let cases = [
            (
                Schema::string().greater_than(1),
                "`gt` applies only to integers and numbers",
            ),
            (
                Schema::boolean().max_length(1),
                "`max_length` applies only to strings, lists, sets and maps",
            ),
            (
                Schema::array(Schema::string()).pattern("a"),
                "`pattern` applies only to strings",
            ),
            (
                Schema::integer().greater_than(0.5),
                "`gt` must be a whole number on an integer",
            ),
            (
                Schema::number().less_than(f64::NAN),
                "`lt` must be a finite number",
            ),
            (
                Schema::integer().multiple_of(0),
                "`multiple_of` must be greater than 0",
            ),
            (
                Schema::number().multiple_of(-0.5),
                "`multiple_of` must be greater than 0",
            ),
        ];

        for (schema, reason) in cases {
            assert_eq!(schema.invalid_constraint(None).as_deref(), Some(reason));
        }
        let unclosed = Schema::string()
            .pattern("(")
            .invalid_constraint(None)
            .unwrap();
        let expected = if cfg!(feature = "regex") {
            "`pattern` is not a valid regular expression: regex parse error"
        } else {
            "`pattern` needs the `regex` feature"
        };
        assert!(unclosed.starts_with(expected), "{unclosed}");
    }

    #[test]
    fn refuses_constraints_on_a_nullable_schema_rather_than_its_inner_one() {
        let nullable = || Schema::nullable(Schema::string());
        let cases = [
            (Schema::nullable(Schema::integer()).greater_than(1), "gt"),
            (
                Schema::nullable(Schema::number()).less_than_or_equal(1),
                "le",
            ),
            (nullable().max_length(1), "max_length"),
            (nullable().pattern("a"), "pattern"),
            (
                Schema::nullable(Schema::object([])).unknown_fields(UnknownFields::Forbid),
                "unknown_fields",
            ),
        ];

        for (schema, constraint) in cases {
            assert_eq!(
                schema.invalid_constraint(None),
                Some(format!(
                    "`{constraint}` applies to the schema inside a nullable one"
                ))
            );
        }
        let item = Schema::object([Field::new("rating", nullable().min_length(1))]);
        assert_eq!(
            item.invalid_constraint(None).as_deref(),
            Some("`min_length` of `rating` applies to the schema inside a nullable one")
        );
        assert!(
            Schema::nullable(Schema::string().min_length(1))
                .invalid_constraint(None)
                .is_none()
        );
        assert!(
            Schema::nullable(Schema::array(Schema::boolean().max_length(1)))
                .invalid_constraint(None)
                .is_some()
        );
    }

    #[test]
    fn checks_the_constraints_inside_a_nullable_schema() {
        let rating = Schema::nullable(Schema::integer().less_than_or_equal(5));

        assert_eq!(check(&rating, json!(null)), Ok(json!(null)));
        assert_eq!(
            check(&rating, json!("6")),
            refused(ErrorKind::LessThanEqual, json!({"le": 5}), json!("6"))
        );
    }

    #[test]
    fn names_the_field_holding_an_invalid_constraint_however_deep() {
        let tag = Schema::model(
            "Tag",
            [Field::new("label", Schema::boolean().min_length(1))],
        );
        let item = Schema::model("Item", [Field::new("tags", Schema::array(tag))]);

        assert_eq!(
            item.invalid_constraint(None).as_deref(),
            Some("`min_length` of `label` applies only to strings, lists, sets and maps")
        );
        assert!(
            Schema::string()
                .min_length(1)
                .invalid_constraint(None)
                .is_none()
        );
    }

    #[test]
    fn schemas_built_alike_are_equal() {
        assert_eq!(
            Schema::number().greater_than(0.5),
            Schema::number().greater_than(0.5)
        );
        assert_ne!(
            Schema::number().greater_than(1),
            Schema::number().greater_than(1.0)
        );
        assert_eq!(Schema::string().pattern("a"), Schema::string().pattern("a"));
        assert_ne!(Schema::string().pattern("a"), Schema::string());
    }

    proptest! {
        #[test]
        fn an_integer_passes_exactly_when_it_is_within_its_limits(
            value in any::<i64>(),
            low in any::<i64>(),
            high in any::<i64>(),
        ) {
            let schema = Schema::integer().greater_than_or_equal(low).less_than(high);

            let passed = check(&schema, json!(value)).is_ok();

            prop_assert_eq!(passed, low <= value && value < high);
        }

        #[test]
        fn a_string_passes_exactly_when_its_characters_fit(
            text in "\\PC{0,8}",
            minimum in 0_usize..6,
            maximum in 0_usize..6,
        ) {
            let schema = Schema::string().min_length(minimum).max_length(maximum);
            let length = text.chars().count();

            let passed = check(&schema, json!(text)).is_ok();

            prop_assert_eq!(passed, minimum <= length && length <= maximum);
        }
    }
}
