use proc_macro2::{Ident, Span};
use syn::spanned::Spanned;
use syn::{Attribute, Expr, ExprLit, ExprUnary, Lit, LitInt, LitStr, Token, UnOp};

use crate::attributes_named;

pub(crate) const EXPECTED_SETTING: &str = "expected `default`, `default = ...`, `password`, or a constraint: \
     `gt`, `ge`, `lt`, `le`, `multiple_of`, `min_length`, `max_length` or `pattern`";

// pydantic's `Field` constraints, each with the `Schema` method it becomes
const CONSTRAINTS: [(&str, &str); 8] = [
    ("gt", "greater_than"),
    ("ge", "greater_than_or_equal"),
    ("lt", "less_than"),
    ("le", "less_than_or_equal"),
    ("multiple_of", "multiple_of"),
    ("min_length", "min_length"),
    ("max_length", "max_length"),
    ("pattern", "pattern"),
];

const NEEDS_REGEX: &str = "`pattern` needs thermite's `regex` feature";

pub(crate) const EXPECTED_CONTAINER_SETTING: &str =
    "expected `unknown_fields = \"ignore\"`; defaults and constraints go on the fields";

const FORBID_THROUGH_SERDE: &str = "`unknown_fields` takes only \"ignore\"; to forbid them, \
     use `#[serde(deny_unknown_fields)]`, so serde refuses them too";

// what `#[model(...)]` on the struct itself sets
#[derive(Default)]
pub(crate) struct ModelContainer {
    // where `unknown_fields = "ignore"` is written
    pub(crate) ignores_unknown_fields: Option<Span>,
}

pub(crate) fn container(attributes: &[Attribute]) -> syn::Result<ModelContainer> {
    let mut container = ModelContainer::default();
    for attribute in attributes_named(attributes, "model") {
        attribute.parse_nested_meta(|meta| {
            if !meta.path.is_ident("unknown_fields") {
                return Err(meta.error(EXPECTED_CONTAINER_SETTING));
            }
            if container.ignores_unknown_fields.is_some() {
                return Err(meta.error("`unknown_fields` is already set"));
            }
            let value: LitStr = meta.value()?.parse()?;
            if value.value() != "ignore" {
                return Err(syn::Error::new(value.span(), FORBID_THROUGH_SERDE));
            }
            container.ignores_unknown_fields = Some(meta.path.span());
            Ok(())
        })?;
    }
    Ok(container)
}

#[derive(Default)]
pub(crate) struct ModelField {
    pub(crate) default: Option<DefaultSetting>,
    pub(crate) password: bool,
    // in the order written, each at most once
    pub(crate) constraints: Vec<Constraint>,
}

pub(crate) enum DefaultSetting {
    // `#[model(default = ...)]`
    Value(Expr),
    // `#[model(default)]`, the type's own default as `DefaultValue` gives it
    OfType,
}

// `#[model(ge = 0)]`, applied to the field's schema as `.greater_than_or_equal(0)`
pub(crate) struct Constraint {
    name: &'static str,
    pub(crate) method: Ident,
    pub(crate) value: Expr,
}

pub(crate) fn field(attributes: &[Attribute]) -> syn::Result<ModelField> {
    let mut field = ModelField::default();
    for attribute in attributes_named(attributes, "model") {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                if field.default.is_some() {
                    return Err(meta.error("the default is already set"));
                }
                field.default = Some(if meta.input.peek(Token![=]) {
                    DefaultSetting::Value(meta.value()?.parse()?)
                } else {
                    DefaultSetting::OfType
                });
                return Ok(());
            }
            if meta.path.is_ident("password") {
                if field.password {
                    return Err(meta.error("`password` is already set"));
                }
                if !meta.input.is_empty() && !meta.input.peek(Token![,]) {
                    return Err(meta.error("`password` takes no value"));
                }
                field.password = true;
                return Ok(());
            }
            let Some((name, method)) = CONSTRAINTS
                .into_iter()
                .find(|(name, _)| meta.path.is_ident(name))
            else {
                return Err(meta.error(EXPECTED_SETTING));
            };
            if field
                .constraints
                .iter()
                .any(|constraint| constraint.name == name)
            {
                return Err(meta.error(format!("`{name}` is already set")));
            }
            if !meta.input.peek(Token![=]) {
                return Err(meta.error(format!("`{name}` needs a value, as in `{name} = ...`")));
            }
            if name == "pattern" && cfg!(not(feature = "regex")) {
                return Err(meta.error(NEEDS_REGEX));
            }
            let mut value = meta.value()?.parse()?;
            if matches!(name, "gt" | "ge" | "lt" | "le" | "multiple_of") {
                widen_integer_literal(&mut value);
            }
            field.constraints.push(Constraint {
                name,
                method: Ident::new(method, meta.path.span()),
                value,
            });
            Ok(())
        })?;
    }
    Ok(field)
}

// an unsuffixed integer passed to `impl Into<Limit>` falls back to `i32`, too narrow for `le = 5_000_000_000`
fn widen_integer_literal(value: &mut Expr) {
    let (negative, target) = match value {
        Expr::Unary(ExprUnary {
            op: UnOp::Neg(_),
            expr,
            ..
        }) => (true, &mut **expr),
        other => (false, other),
    };
    if let Expr::Lit(ExprLit {
        lit: Lit::Int(literal),
        ..
    }) = target
        && literal.suffix().is_empty()
    {
        let suffix = if negative || literal.base10_parse::<i64>().is_ok() {
            "i64"
        } else {
            "u64"
        };
        let widened = format!("{}{suffix}", literal.base10_digits());
        *literal = LitInt::new(&widened, literal.span());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use quote::ToTokens;
    use syn::parse_quote;

    use super::*;

    fn default_value(attributes: &[Attribute]) -> Option<Expr> {
        match field(attributes).unwrap().default {
            Some(DefaultSetting::Value(expression)) => Some(expression),
            _ => None,
        }
    }

    fn error(attributes: &[Attribute]) -> String {
        field(attributes).err().unwrap().to_string()
    }

    #[test]
    fn reads_the_default_expression() {
        let attributes: [Attribute; 2] = [
            parse_quote!(#[serde(default)]),
            parse_quote!(#[model(default = Vec::<String>::new())]),
        ];

        let default = default_value(&attributes).unwrap();

        assert_eq!(
            default.to_token_stream().to_string(),
            "Vec :: < String > :: new ()"
        );
    }

    // syn parses arrays, references and blocks only with its `full` feature
    #[test]
    fn reads_any_expression_as_the_default() {
        let attributes: [[Attribute; 1]; 3] = [
            [parse_quote!(#[model(default = ["a", "b"])])],
            [parse_quote!(#[model(default = &[1][..])])],
            [parse_quote!(#[model(default = if cfg!(test) { 1 } else { 2 })])],
        ];

        for attributes in attributes {
            assert!(default_value(&attributes).is_some());
        }
    }

    #[test]
    fn reads_a_plain_default_as_the_type_default() {
        let attributes: [Attribute; 1] = [parse_quote!(#[model(default)])];

        let default = field(&attributes).unwrap().default;

        assert!(matches!(default, Some(DefaultSetting::OfType)));
    }

    #[test]
    fn reads_each_constraint_as_its_schema_method_in_the_order_written() {
        let attributes: [Attribute; 2] = [
            parse_quote!(#[model(le = 100, gt = -1, multiple_of = 0.5, default = 5)]),
            parse_quote!(#[model(ge = LIMIT, lt = 9, min_length = 1, max_length = 3)]),
        ];

        let field = field(&attributes).unwrap();

        let constraints: Vec<String> = field
            .constraints
            .iter()
            .map(|constraint| {
                format!(
                    "{}({})",
                    constraint.method,
                    constraint.value.to_token_stream()
                )
            })
            .collect();
        assert_eq!(
            constraints,
            [
                "less_than_or_equal(100i64)",
                "greater_than(- 1i64)",
                "multiple_of(0.5)",
                "greater_than_or_equal(LIMIT)",
                "less_than(9i64)",
                "min_length(1)",
                "max_length(3)",
            ]
        );
        assert!(field.default.is_some());
    }

    #[cfg(feature = "regex")]
    #[test]
    fn reads_a_pattern_with_the_regex_feature() {
        let attributes: [Attribute; 1] = [parse_quote!(#[model(pattern = "^a")])];

        let field = field(&attributes).unwrap();

        assert_eq!(field.constraints[0].method, "pattern");
        assert_eq!(
            field.constraints[0].value.to_token_stream().to_string(),
            "\"^a\""
        );
    }

    #[cfg(not(feature = "regex"))]
    #[test]
    fn refuses_a_pattern_without_the_regex_feature() {
        let attributes: [Attribute; 1] = [parse_quote!(#[model(pattern = "^a")])];

        let error = field(&attributes).err().unwrap();

        assert_eq!(error.to_string(), NEEDS_REGEX);
    }

    #[test]
    fn widens_an_unsuffixed_integer_limit_past_i32() {
        let attributes: [Attribute; 1] = [parse_quote!(
            #[model(le = 5_000_000_000, lt = 18_000_000_000_000_000_000, ge = -3_000_000_000, gt = 1u8, multiple_of = 0.5)]
        )];

        let field = field(&attributes).unwrap();

        let values: Vec<String> = field
            .constraints
            .iter()
            .map(|constraint| constraint.value.to_token_stream().to_string())
            .collect();
        assert_eq!(
            values,
            [
                "5000000000i64",
                "18000000000000000000u64",
                "- 3000000000i64",
                "1u8",
                "0.5"
            ]
        );
    }

    #[test]
    fn rejects_unknown_and_repeated_settings() {
        let unknown: [Attribute; 1] = [parse_quote!(#[model(rename = "id")])];
        let repeated_default: [Attribute; 2] = [
            parse_quote!(#[model(default)]),
            parse_quote!(#[model(default = 2)]),
        ];
        let repeated_constraint: [Attribute; 2] = [
            parse_quote!(#[model(ge = 1)]),
            parse_quote!(#[model(ge = 2)]),
        ];

        assert_eq!(error(&unknown), EXPECTED_SETTING);
        assert_eq!(error(&repeated_default), "the default is already set");
        assert_eq!(error(&repeated_constraint), "`ge` is already set");
    }

    #[test]
    fn reads_unknown_fields_ignored_on_the_struct() {
        let ignored: [Attribute; 1] = [parse_quote!(#[model(unknown_fields = "ignore")])];
        let plain: [Attribute; 1] = [parse_quote!(#[serde(rename_all = "camelCase")])];

        assert!(
            container(&ignored)
                .unwrap()
                .ignores_unknown_fields
                .is_some()
        );
        assert!(container(&plain).unwrap().ignores_unknown_fields.is_none());
    }

    #[test]
    fn rejects_other_settings_on_the_struct() {
        let error = |attributes: &[Attribute]| container(attributes).err().unwrap().to_string();
        let forbid: [Attribute; 1] = [parse_quote!(#[model(unknown_fields = "forbid")])];
        let repeated: [Attribute; 2] = [
            parse_quote!(#[model(unknown_fields = "ignore")]),
            parse_quote!(#[model(unknown_fields = "ignore")]),
        ];
        let field_setting: [Attribute; 1] = [parse_quote!(#[model(default = 1)])];

        assert_eq!(error(&forbid), FORBID_THROUGH_SERDE);
        assert_eq!(error(&repeated), "`unknown_fields` is already set");
        assert_eq!(error(&field_setting), EXPECTED_CONTAINER_SETTING);
    }

    #[test]
    fn reads_a_field_marked_as_a_password() {
        let marked: [Attribute; 1] = [parse_quote!(#[model(min_length = 8, password)])];
        let plain: [Attribute; 1] = [parse_quote!(#[model(min_length = 8)])];

        assert!(field(&marked).unwrap().password);
        assert!(!field(&plain).unwrap().password);
    }

    #[test]
    fn rejects_a_repeated_password_or_one_with_a_value() {
        let repeated: [Attribute; 2] = [
            parse_quote!(#[model(password)]),
            parse_quote!(#[model(password)]),
        ];
        let valued: [Attribute; 1] = [parse_quote!(#[model(password = true)])];
        let listed: [Attribute; 1] = [parse_quote!(#[model(password(true))])];

        assert_eq!(error(&repeated), "`password` is already set");
        assert_eq!(error(&valued), "`password` takes no value");
        assert_eq!(error(&listed), "`password` takes no value");
    }

    #[test]
    fn rejects_a_constraint_without_a_value() {
        let attributes: [Attribute; 1] = [parse_quote!(#[model(max_length)])];

        assert_eq!(
            error(&attributes),
            "`max_length` needs a value, as in `max_length = ...`"
        );
    }
}
