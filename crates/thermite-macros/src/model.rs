use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error, Expr, Field, Fields, parse_quote};

use crate::enumeration;
use crate::field_type::FieldType;
use crate::model_attributes::{DefaultSetting, ModelContainer};
use crate::rfc3339::{self, Rfc3339, With};
use crate::serde_attributes::{self, SerdeContainer};
use crate::{attributes_named, model_attributes};

const NAMED_FIELDS_ONLY: &str =
    "`Model` can only be derived for structs with named fields and enums with unit variants";

const OPTION_DEFAULTS_TO_NONE: &str = "an `Option` field already defaults to `None`; \
     `default = value` gives it another default, which a missing field takes while `null` \
     stays `None`";

const PATCH_NEEDS_SERDE_DEFAULT: &str = "a `Patch` field needs `#[serde(default)]`, so that a \
     field left out reads as `Patch::Missing` rather than `Patch::Null`";

const PATCH_HAS_NO_DEFAULT: &str = "a `Patch` field left out is `Patch::Missing`, which keeps \
     the value it stands for, so it takes no `#[model(default)]`";

pub(crate) fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let container = serde_attributes::container(&input.attrs)?;
    let named = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => named,
            _ => return Err(Error::new(input.ident.span(), NAMED_FIELDS_ONLY)),
        },
        Data::Enum(data) => {
            if let Some(attribute) = attributes_named(&input.attrs, "model").next() {
                return Err(Error::new_spanned(
                    attribute,
                    "`#[model(...)]` goes on a struct and its fields, not on an enum",
                ));
            }
            return enumeration::expand(input, data, &container);
        }
        Data::Union(_) => return Err(Error::new(input.ident.span(), NAMED_FIELDS_ONLY)),
    };
    let declarations = named
        .named
        .iter()
        .map(|field| declare(field, &container))
        .collect::<syn::Result<Vec<_>>>()?;
    let model = model_attributes::container(&input.attrs)?;
    let unknown_fields = unknown_fields(&container, &model)?;
    // a bound on each type parameter, as serde does, so private field types stay out of the impl
    let mut generics = input.generics.clone();
    for parameter in generics.type_params_mut() {
        parameter.bounds.push(parse_quote!(::thermite::ToSchema));
    }
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::thermite::Model for #name #type_generics #where_clause {
            fn fields() -> ::std::vec::Vec<::thermite::Field> {
                ::std::vec![#(#declarations),*]
            }
            #unknown_fields
        }
    })
}

// serde and validation agree on each struct, so a body serde decodes needs no validation for unknown fields; one choosing neither may only be sent or read where they are never refused
fn unknown_fields(
    serde: &SerdeContainer,
    model: &ModelContainer,
) -> syn::Result<Option<TokenStream>> {
    match (serde.deny_unknown_fields, model.ignores_unknown_fields) {
        (true, None) => Ok(Some(quote! {
            fn unknown_fields() -> ::thermite::UnknownFields {
                ::thermite::UnknownFields::DecoderForbids
            }
        })),
        (false, Some(_)) => Ok(None),
        (true, Some(span)) => Err(Error::new(
            span,
            "`unknown_fields = \"ignore\"` contradicts `#[serde(deny_unknown_fields)]`",
        )),
        (false, None) => Ok(Some(quote! {
            fn unknown_fields() -> ::thermite::UnknownFields {
                ::thermite::UnknownFields::NotChosen
            }
        })),
    }
}

fn declare(field: &Field, container: &SerdeContainer) -> syn::Result<TokenStream> {
    let field_type = FieldType::of(&field.ty)?;
    let is_patch = matches!(field_type, FieldType::Patch(_));
    let serde = serde_attributes::field(&field.attrs)?;
    let with = serde.with.as_ref().map(With::parse).transpose()?;
    // a bare `OffsetDateTime` is told the attribute to add before anything else about its serde attributes
    if with.is_none() {
        rfc3339::refuse_bare(field_type)?;
    }
    let reads_option = with.is_some_and(|with| with.module == Rfc3339::Optional);
    let serde_default = serde.takes_default(is_patch, reads_option)?;
    if let Some(with) = with {
        with.check(field_type, serde_default)?;
    }
    let model = model_attributes::field(&field.attrs)?;
    // syn keeps the name optional even in named fields, so this cannot be proved by the types
    let ident = field
        .ident
        .as_ref()
        .ok_or_else(|| Error::new_spanned(field, NAMED_FIELDS_ONLY))?;
    let name = serde.rename.unwrap_or_else(|| {
        let name = ident.unraw().to_string();
        match container.rename_all {
            Some(rule) => rule.apply_to_field(&name),
            None => name,
        }
    });
    let schema_type = field_type.schema_type();
    let presence = match (field_type, &model.default) {
        (FieldType::Plain(_), None) => TokenStream::new(),
        (FieldType::Optional(_), None) => quote!(.optional()),
        (FieldType::Patch(_), None) if !serde_default => {
            return Err(Error::new(ident.span(), PATCH_NEEDS_SERDE_DEFAULT));
        }
        (FieldType::Patch(_), None) => quote!(.keep_missing()),
        (FieldType::Plain(_), Some(DefaultSetting::Value(default))) => {
            quote!(.with_default(#default))
        }
        (FieldType::Plain(field_type), Some(DefaultSetting::OfType)) => {
            quote_spanned!(field_type.span()=>
                .with_default(<#field_type as ::thermite::DefaultValue>::default_value()))
        }
        (FieldType::Optional(_), Some(DefaultSetting::Value(default))) if is_none(default) => {
            return Err(Error::new(default.span(), OPTION_DEFAULTS_TO_NONE));
        }
        // the default is the value inside the `Option`
        (FieldType::Optional(_), Some(DefaultSetting::Value(default))) => {
            quote!(.optional().with_default(#default))
        }
        (FieldType::Optional(_), Some(DefaultSetting::OfType)) => {
            return Err(Error::new(field.span(), OPTION_DEFAULTS_TO_NONE));
        }
        (FieldType::Patch(_), Some(_)) => {
            return Err(Error::new(field.span(), PATCH_HAS_NO_DEFAULT));
        }
    };
    // the constraints of an `Option` or a `Patch` field apply to the value inside it
    let constraints = model.constraints.iter().map(|constraint| {
        let (method, value) = (&constraint.method, &constraint.value);
        quote!(.#method(#value))
    });
    let mut schema = match with {
        Some(with) => with.schema(),
        None => {
            quote_spanned!(schema_type.span()=> <#schema_type as ::thermite::ToSchema>::schema())
        }
    };
    if model.password {
        schema.extend(quote!(.into_password()));
    }
    Ok(quote!(::thermite::Field::new(#name, #schema #(#constraints)*) #presence))
}

// by its last segment, so `Option::<i64>::None` and `None::<i64>` count too
fn is_none(expression: &Expr) -> bool {
    let Expr::Path(path) = expression else {
        return false;
    };
    path.path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "None")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn expanded(input: &DeriveInput) -> String {
        expand(input).unwrap().to_string()
    }

    fn error(input: &DeriveInput) -> String {
        expand(input).unwrap_err().to_string()
    }

    #[test]
    fn declares_each_field_with_its_schema_and_presence() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Filter {
                r#type: String,
                done: Option<bool>,
                #[model(default = 20)]
                limit: i64,
            }
        };

        let expected = quote! {
            #[automatically_derived]
            impl ::thermite::Model for Filter {
                fn fields() -> ::std::vec::Vec<::thermite::Field> {
                    ::std::vec![
                        ::thermite::Field::new("type", <String as ::thermite::ToSchema>::schema()),
                        ::thermite::Field::new("done", <bool as ::thermite::ToSchema>::schema()).optional(),
                        ::thermite::Field::new("limit", <i64 as ::thermite::ToSchema>::schema()).with_default(20)
                    ]
                }
            }
        };
        assert_eq!(expanded(&input), expected.to_string());
    }

    #[cfg(feature = "time")]
    #[test]
    fn declares_a_field_read_as_rfc_3339_as_a_date_and_time() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Booking {
                #[serde(with = "time::serde::rfc3339")]
                starts: OffsetDateTime,
                #[serde(default, with = "::time::serde::rfc3339::option")]
                #[model(default = "2032-04-23T10:00:00Z")]
                ends: Option<OffsetDateTime>,
            }
        };

        let expected = quote! {
            #[automatically_derived]
            impl ::thermite::Model for Booking {
                fn fields() -> ::std::vec::Vec<::thermite::Field> {
                    ::std::vec![
                        ::thermite::Field::new("starts", ::thermite::Schema::date_time()),
                        ::thermite::Field::new("ends", ::thermite::Schema::date_time())
                            .optional()
                            .with_default("2032-04-23T10:00:00Z")
                    ]
                }
            }
        };
        assert_eq!(expanded(&input), expected.to_string());
    }

    #[test]
    fn refuses_an_offset_date_time_without_the_rfc_3339_module() {
        let input = parse_quote! {
            struct Booking {
                starts: time::OffsetDateTime,
            }
        };

        let defaulted = parse_quote! {
            struct Reminder {
                #[serde(default)]
                at: Option<OffsetDateTime>,
            }
        };

        assert!(error(&input).starts_with("time writes an `OffsetDateTime` in its own format"));
        assert!(error(&defaulted).contains("time::serde::rfc3339::option"));
    }

    #[test]
    fn names_fields_as_serde_does() {
        let input = parse_quote! {
            #[serde(rename_all = "camelCase")]
            #[model(unknown_fields = "ignore")]
            struct Item {
                item_id: i64,
                #[serde(rename = "Label")]
                display_name: String,
            }
        };

        let expanded = expanded(&input);

        assert!(expanded.contains(r#"Field :: new ("itemId""#), "{expanded}");
        assert!(expanded.contains(r#"Field :: new ("Label""#), "{expanded}");
    }

    #[test]
    fn forbids_unknown_fields_when_serde_denies_them() {
        let denied = parse_quote! {
            #[serde(deny_unknown_fields)]
            struct Login {
                username: String,
            }
        };
        let ignored = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Login {
                username: String,
            }
        };
        let forbid = "fn unknown_fields () -> :: thermite :: UnknownFields { \
             :: thermite :: UnknownFields :: DecoderForbids }";

        assert!(expanded(&denied).contains(forbid), "{}", expanded(&denied));
        assert!(!expanded(&ignored).contains("unknown_fields"));
    }

    #[test]
    fn a_struct_choosing_neither_leaves_unknown_fields_not_chosen() {
        let neither = parse_quote! {
            struct Item {
                name: String,
            }
        };
        let not_chosen = "fn unknown_fields () -> :: thermite :: UnknownFields { \
             :: thermite :: UnknownFields :: NotChosen }";

        assert!(
            expanded(&neither).contains(not_chosen),
            "{}",
            expanded(&neither)
        );
    }

    #[test]
    fn a_struct_cannot_both_refuse_and_ignore_unknown_fields() {
        let both = parse_quote! {
            #[serde(deny_unknown_fields)]
            #[model(unknown_fields = "ignore")]
            struct Login {
                username: String,
            }
        };

        assert_eq!(
            error(&both),
            "`unknown_fields = \"ignore\"` contradicts `#[serde(deny_unknown_fields)]`"
        );
    }

    #[test]
    fn bounds_each_type_parameter_of_a_generic_model() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Page<'a, T, U: Copy> where T: Clone {
                items: Vec<T>,
                next: Option<&'a U>,
            }
        };

        let expanded = expanded(&input);

        assert!(
            expanded.contains(
                "impl < 'a , T : :: thermite :: ToSchema , U : Copy + :: thermite :: ToSchema > \
                 :: thermite :: Model for Page < 'a , T , U > where T : Clone"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn only_a_single_argument_option_by_that_name_is_optional() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Odd {
                vector: Vec<i64>,
                qualified: <Self as Trait>::Option<i64>,
                pair: Option<i64, i64>,
                reference: &'static str,
                lifetime: Option<'static>,
                bare: Option,
            }
        };

        assert!(!expanded(&input).contains("optional"));
    }

    #[test]
    fn rejects_anything_but_a_struct_with_named_fields() {
        let union = parse_quote!(
            union Bits {
                whole: u32,
            }
        );
        let tuple = parse_quote!(
            struct Pair(i64, i64);
        );
        let unit = parse_quote!(
            struct Nothing;
        );

        for input in [union, tuple, unit] {
            assert_eq!(error(&input), NAMED_FIELDS_ONLY);
        }
    }

    #[test]
    fn rejects_field_settings_on_the_struct_and_any_on_an_enum() {
        let on_struct = parse_quote! {
            #[model(default = 1)]
            struct Item {}
        };
        let on_enum = parse_quote! {
            #[model(unknown_fields = "ignore")]
            enum Colour { Red }
        };

        assert_eq!(
            error(&on_struct),
            model_attributes::EXPECTED_CONTAINER_SETTING
        );
        assert_eq!(
            error(&on_enum),
            "`#[model(...)]` goes on a struct and its fields, not on an enum"
        );
    }

    #[test]
    fn declares_a_plain_default_as_the_type_default() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Filter {
                #[model(default)]
                tags: Vec<String>,
            }
        };

        assert!(
            expanded(&input).contains(
                ". with_default (< Vec < String > as :: thermite :: DefaultValue > :: default_value ())"
            ),
            "{}",
            expanded(&input)
        );
    }

    #[test]
    fn applies_constraints_to_the_schema_inside_an_option() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(max_length = 50)]
                description: Option<String>,
                #[model(gt = 0, default = 1)]
                quantity: u32,
            }
        };

        let expanded = expanded(&input);

        assert!(
            expanded.contains(
                "Field :: new (\"description\" , < String as :: thermite :: ToSchema > :: schema () \
                 . max_length (50)) . optional ()"
            ),
            "{expanded}"
        );
        assert!(
            expanded.contains(
                "< u32 as :: thermite :: ToSchema > :: schema () . greater_than (0i64)) . with_default (1)"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn declares_a_default_on_an_option_field_as_nullable_with_that_default() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(ge = 1, default = 5)]
                count: Option<i64>,
            }
        };

        let expanded = expanded(&input);

        assert!(
            expanded.contains(
                "< i64 as :: thermite :: ToSchema > :: schema () . greater_than_or_equal (1i64)) . optional () . with_default (5)"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn marks_a_password_field_before_its_constraints_inside_an_option() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Login {
                #[model(min_length = 8, password)]
                password: String,
                #[model(password)]
                client_secret: Option<String>,
            }
        };

        let expanded = expanded(&input);

        assert!(
            expanded.contains(
                "Field :: new (\"password\" , < String as :: thermite :: ToSchema > :: schema () \
                 . into_password () . min_length (8))"
            ),
            "{expanded}"
        );
        assert!(
            expanded.contains(
                "Field :: new (\"client_secret\" , < String as :: thermite :: ToSchema > :: schema () \
                 . into_password ()) . optional ()"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn rejects_a_default_of_none_on_an_option_field() {
        let none = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(default = None)]
                count: Option<i64>,
            }
        };
        let plain = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(default)]
                count: Option<i64>,
            }
        };

        let qualified = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(default = Option::<i64>::None)]
                count: Option<i64>,
            }
        };
        let turbofish = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(default = None::<i64>)]
                count: Option<i64>,
            }
        };

        for input in [none, plain, qualified, turbofish] {
            assert_eq!(error(&input), OPTION_DEFAULTS_TO_NONE);
        }
    }

    #[test]
    fn declares_a_patch_field_as_kept_missing_with_constraints_inside() {
        let input = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct ItemChange {
                #[serde(default, skip_serializing_if = "Patch::is_missing")]
                #[model(max_length = 50)]
                description: thermite::Patch<String>,
            }
        };

        let expanded = expanded(&input);

        assert!(
            expanded.contains(
                "Field :: new (\"description\" , < String as :: thermite :: ToSchema > :: schema () \
                 . max_length (50)) . keep_missing ()"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn rejects_a_patch_field_without_serde_default_or_with_a_model_default() {
        let without_serde_default = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct ItemChange {
                description: Patch<String>,
            }
        };
        let with_model_default = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct ItemChange {
                #[serde(default)]
                #[model(default = "none")]
                description: Patch<String>,
            }
        };
        let double_option = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct ItemChange {
                description: Option<Option<String>>,
            }
        };

        assert_eq!(error(&without_serde_default), PATCH_NEEDS_SERDE_DEFAULT);
        assert_eq!(error(&with_model_default), PATCH_HAS_NO_DEFAULT);
        assert!(error(&double_option).contains("thermite::Patch<T>"));
    }

    #[test]
    fn passes_on_attribute_errors() {
        let container = parse_quote! {
            #[serde(transparent)]
            #[model(unknown_fields = "ignore")]
            struct Item {}
        };
        let serde_field = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[serde(skip)]
                count: i64,
            }
        };
        let model_field = parse_quote! {
            #[model(unknown_fields = "ignore")]
            struct Item {
                #[model(optional)]
                count: i64,
            }
        };

        assert_eq!(
            error(&container),
            "`#[serde(transparent)]` is not supported by `#[derive(Model)]`"
        );
        assert_eq!(
            error(&serde_field),
            "`#[serde(skip)]` is not supported by `#[derive(Model)]`"
        );
        assert_eq!(error(&model_field), model_attributes::EXPECTED_SETTING);
    }
}
