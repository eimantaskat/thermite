use proc_macro2::Span;
use quote::ToTokens;
use syn::meta::ParseNestedMeta;
use syn::spanned::Spanned;
use syn::{Attribute, LitStr, Token, token};

use crate::attributes_named;
use crate::rename_rule::RenameRule;
use crate::rfc3339;

// attributes that leave the names and shapes serde reads unchanged
const IGNORED_ON_CONTAINER: &[&str] = &["bound", "crate", "expecting", "rename"];
const IGNORED_ON_FIELD: &[&str] = &[
    "bound",
    "serialize_with",
    "skip_serializing",
    "skip_serializing_if",
];

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SerdeContainer {
    pub(crate) rename_all: Option<RenameRule>,
    pub(crate) deny_unknown_fields: bool,
}

pub(crate) const PATCH_DEFAULT_ALONE: &str = "a `Patch` field takes `#[serde(default)]` without \
     a value, so that a field left out reads as `Patch::Missing`";

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SerdeField {
    pub(crate) rename: Option<String>,
    // judged by `takes_default` once the field's type and module are known
    default: Option<DefaultAttribute>,
    pub(crate) with: Option<WithModule>,
}

// `#[serde(default)]`, plain or with a function's name
#[derive(Debug, Clone, Copy)]
struct DefaultAttribute {
    span: Span,
    alone: bool,
}

// the module `#[serde(with = "...")]` names, as written
#[derive(Debug, Clone)]
pub(crate) struct WithModule {
    pub(crate) path: String,
    pub(crate) span: Span,
}

// spans have no equality, so attributes are equal when they say the same
impl PartialEq for DefaultAttribute {
    fn eq(&self, other: &Self) -> bool {
        self.alone == other.alone
    }
}

impl Eq for DefaultAttribute {}

impl PartialEq for WithModule {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for WithModule {}

impl SerdeField {
    // a plain `#[serde(default)]` is taken only by a `Patch` field and one read with `rfc3339::option`
    pub(crate) fn takes_default(&self, is_patch: bool, reads_option: bool) -> syn::Result<bool> {
        let Some(DefaultAttribute { span, alone }) = self.default else {
            return Ok(false);
        };
        match (alone, is_patch, reads_option) {
            (true, true, _) | (true, _, true) => Ok(true),
            (false, true, _) => Err(syn::Error::new(span, PATCH_DEFAULT_ALONE)),
            (false, _, true) => Err(syn::Error::new(span, rfc3339::DEFAULT_ALONE)),
            (_, false, false) => Err(syn::Error::new(span, USE_MODEL_DEFAULT)),
        }
    }
}

const USE_MODEL_DEFAULT: &str =
    "`#[serde(default)]` is not read by `#[derive(Model)]`, use `#[model(default = ...)]`";

pub(crate) fn container(attributes: &[Attribute]) -> syn::Result<SerdeContainer> {
    let mut container = SerdeContainer::default();
    for attribute in attributes_named(attributes, "serde") {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename_all") {
                if let Some(rule) = deserialize_value(&meta)? {
                    container.rename_all = Some(RenameRule::parse(&rule)?);
                }
                Ok(())
            } else if meta.path.is_ident("deny_unknown_fields") {
                container.deny_unknown_fields = true;
                Ok(())
            } else {
                skip_ignored(&meta, IGNORED_ON_CONTAINER)
            }
        })?;
    }
    Ok(container)
}

pub(crate) fn field(attributes: &[Attribute]) -> syn::Result<SerdeField> {
    let mut field = SerdeField::default();
    for attribute in attributes_named(attributes, "serde") {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                if let Some(name) = deserialize_value(&meta)? {
                    field.rename = Some(name.value());
                }
                Ok(())
            } else if meta.path.is_ident("default") {
                let alone = meta.input.is_empty() || meta.input.peek(Token![,]);
                if !alone {
                    meta.value()?.parse::<LitStr>()?;
                }
                field.default = Some(DefaultAttribute {
                    span: meta.path.span(),
                    alone,
                });
                Ok(())
            } else if meta.path.is_ident("with") {
                let module: LitStr = meta.value()?.parse()?;
                field.with = Some(WithModule {
                    path: module.value(),
                    span: module.span(),
                });
                Ok(())
            } else {
                skip_ignored(&meta, IGNORED_ON_FIELD)
            }
        })?;
    }
    Ok(field)
}

// only the deserialize half matters, since a model describes what requests are read into
fn deserialize_value(meta: &ParseNestedMeta) -> syn::Result<Option<LitStr>> {
    if meta.input.peek(Token![=]) {
        return Ok(Some(meta.value()?.parse()?));
    }
    let mut value = None;
    meta.parse_nested_meta(|nested| {
        if nested.path.is_ident("deserialize") {
            value = Some(nested.value()?.parse()?);
            Ok(())
        } else if nested.path.is_ident("serialize") {
            nested.value()?.parse::<LitStr>()?;
            Ok(())
        } else {
            Err(nested.error("expected `serialize` or `deserialize`"))
        }
    })?;
    Ok(value)
}

fn skip_ignored(meta: &ParseNestedMeta, ignored: &[&str]) -> syn::Result<()> {
    if meta.path.is_ident("default") {
        return Err(meta.error(USE_MODEL_DEFAULT));
    }
    if !ignored.iter().any(|name| meta.path.is_ident(name)) {
        let path = meta.path.to_token_stream();
        return Err(meta.error(format!(
            "`#[serde({path})]` is not supported by `#[derive(Model)]`"
        )));
    }
    if meta.input.peek(Token![=]) {
        meta.value()?.parse::<LitStr>()?;
    } else if meta.input.peek(token::Paren) {
        meta.parse_nested_meta(|nested| skip_ignored(&nested, &["serialize", "deserialize"]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use syn::parse_quote;

    use super::*;

    #[test]
    fn follows_the_names_serde_deserializes() {
        let renamed: [Attribute; 2] = [
            parse_quote!(#[serde(rename_all = "camelCase")]),
            parse_quote!(#[serde(rename_all(serialize = "UPPERCASE", deserialize = "kebab-case"))]),
        ];
        let field: [Attribute; 2] = [
            parse_quote!(#[serde(rename = "id")]),
            parse_quote!(#[serde(rename(deserialize = "key", serialize = "out"))]),
        ];

        assert_eq!(
            container(&renamed).unwrap().rename_all,
            Some(RenameRule::Kebab)
        );
        assert_eq!(super::field(&field).unwrap().rename.as_deref(), Some("key"));
    }

    #[test]
    fn reads_deny_unknown_fields_beside_other_attributes() {
        let denied: [Attribute; 2] = [
            parse_quote!(#[serde(rename_all = "camelCase")]),
            parse_quote!(#[serde(crate = "serde", deny_unknown_fields)]),
        ];

        assert_eq!(
            container(&denied).unwrap(),
            SerdeContainer {
                rename_all: Some(RenameRule::Camel),
                deny_unknown_fields: true,
            }
        );
    }

    #[test]
    fn a_rename_for_serializing_only_keeps_the_name() {
        let renamed: [Attribute; 1] = [parse_quote!(#[serde(rename(serialize = "out"))])];
        let renamed_all: [Attribute; 1] =
            [parse_quote!(#[serde(rename_all(serialize = "camelCase"))])];

        assert_eq!(field(&renamed).unwrap(), SerdeField::default());
        assert_eq!(container(&renamed_all).unwrap(), SerdeContainer::default());
    }

    #[test]
    fn ignores_attributes_that_keep_what_serde_reads() {
        let on_container: [Attribute; 3] = [
            parse_quote!(#[derive(Debug)]),
            parse_quote!(#[serde(expecting = "a page", crate = "serde")]),
            parse_quote!(#[serde(bound = "T: Clone", rename(deserialize = "Other"))]),
        ];
        let on_field: [Attribute; 1] = [parse_quote!(
            #[serde(skip_serializing, skip_serializing_if = "Option::is_none",
                serialize_with = "hex", bound(deserialize = "T: Clone"))]
        )];

        assert_eq!(container(&on_container).unwrap(), SerdeContainer::default());
        assert_eq!(field(&on_field).unwrap(), SerdeField::default());
    }

    #[test]
    fn rejects_attributes_that_change_what_serde_reads() {
        let on_container: [Attribute; 1] = [parse_quote!(#[serde(tag = "type")])];
        let on_field: [Attribute; 1] = [parse_quote!(#[serde(flatten)])];
        let nested: [Attribute; 1] = [parse_quote!(#[serde(bound(other = "T: Clone"))])];

        assert_eq!(
            container(&on_container).unwrap_err().to_string(),
            "`#[serde(tag)]` is not supported by `#[derive(Model)]`"
        );
        assert_eq!(
            field(&on_field).unwrap_err().to_string(),
            "`#[serde(flatten)]` is not supported by `#[derive(Model)]`"
        );
        assert_eq!(
            field(&nested).unwrap_err().to_string(),
            "`#[serde(other)]` is not supported by `#[derive(Model)]`"
        );
    }

    // the core answers 422 for a missing field before serde could fill it in or read its alias
    #[test]
    fn rejects_attributes_that_would_read_more_than_the_model_declares() {
        let container_default: [Attribute; 1] = [parse_quote!(#[serde(default)])];
        let field_default: [Attribute; 1] = [parse_quote!(#[serde(default = "ten")])];
        let alias: [Attribute; 1] = [parse_quote!(#[serde(alias = "identifier")])];
        let use_model_default =
            "`#[serde(default)]` is not read by `#[derive(Model)]`, use `#[model(default = ...)]`";

        assert_eq!(
            container(&container_default).unwrap_err().to_string(),
            use_model_default
        );
        assert_eq!(
            field(&field_default)
                .and_then(|field| field.takes_default(false, false))
                .unwrap_err()
                .to_string(),
            use_model_default
        );
        assert_eq!(
            field(&alias).unwrap_err().to_string(),
            "`#[serde(alias)]` is not supported by `#[derive(Model)]`"
        );
    }

    #[test]
    fn rejects_a_rename_for_neither_direction() {
        let renamed: [Attribute; 1] = [parse_quote!(#[serde(rename(both = "id"))])];

        assert_eq!(
            field(&renamed).unwrap_err().to_string(),
            "expected `serialize` or `deserialize`"
        );
    }

    // the module's name is kept as written; the derive judges it once it knows the field's type
    #[test]
    fn reads_a_plain_default_beside_a_module() {
        let read = field(&[
            parse_quote!(#[serde(with = "time::serde::rfc3339::option")]),
            parse_quote!(#[serde(default)]),
        ])
        .unwrap();
        let valued = field(&[parse_quote!(#[serde(default = "never")])]).unwrap();
        let taken = |field: &SerdeField, is_patch, reads_option| {
            field
                .takes_default(is_patch, reads_option)
                .map_err(|error| error.to_string())
        };

        assert_eq!(
            read.with.as_ref().map(|with| with.path.as_str()),
            Some("time::serde::rfc3339::option")
        );
        assert_eq!(taken(&read, false, true), Ok(true));
        assert_eq!(
            taken(&read, false, false),
            Err(USE_MODEL_DEFAULT.to_owned())
        );
        assert_eq!(
            taken(&valued, false, true),
            Err(rfc3339::DEFAULT_ALONE.to_owned())
        );
    }

    #[test]
    fn compares_fields_by_what_their_attributes_say_not_where() {
        let read = |attribute: Attribute| field(&[attribute]).unwrap();

        assert_eq!(
            read(parse_quote!(#[serde(default, with = "a::b")])),
            read(parse_quote!(#[serde(with = "a::b", default)]))
        );
        assert_ne!(
            read(parse_quote!(#[serde(default)])),
            read(parse_quote!(#[serde(default = "zero")]))
        );
        assert_ne!(
            read(parse_quote!(#[serde(with = "a::b")])),
            read(parse_quote!(#[serde(with = "a::c")]))
        );
    }

    #[test]
    fn reads_a_plain_default_only_on_a_patch_field() {
        let plain = field(&[parse_quote!(
            #[serde(default, skip_serializing_if = "Patch::is_missing")]
        )])
        .unwrap();
        let valued = field(&[parse_quote!(#[serde(default = "nothing")])]).unwrap();
        let taken = |field: &SerdeField, is_patch| {
            field
                .takes_default(is_patch, false)
                .map_err(|error| error.to_string())
        };

        assert_eq!(taken(&plain, true), Ok(true));
        assert_eq!(taken(&SerdeField::default(), true), Ok(false));
        assert_eq!(taken(&plain, false), Err(USE_MODEL_DEFAULT.to_owned()));
        assert_eq!(taken(&valued, true), Err(PATCH_DEFAULT_ALONE.to_owned()));
    }
}
