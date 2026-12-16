use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::{DataEnum, DeriveInput, Error, Fields};

use crate::attributes_named;
use crate::serde_attributes::{self, SerdeContainer};

// an enum of unit variants is a string enum, as serde reads it, documented under the enum's name
pub(crate) fn expand(
    input: &DeriveInput,
    data: &DataEnum,
    container: &SerdeContainer,
) -> syn::Result<TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "an enum deriving `Model` cannot be generic",
        ));
    }
    let values = data
        .variants
        .iter()
        .map(|variant| {
            if !matches!(variant.fields, Fields::Unit) {
                return Err(Error::new_spanned(
                    variant,
                    "an enum deriving `Model` holds only unit variants, read as strings",
                ));
            }
            if let Some(attribute) = attributes_named(&variant.attrs, "model").next() {
                return Err(Error::new_spanned(
                    attribute,
                    "`#[model(...)]` goes on the fields of a struct, not on a variant",
                ));
            }
            let serde = serde_attributes::field(&variant.attrs)?;
            if let Some(with) = &serde.with {
                return Err(Error::new(
                    with.span,
                    "`#[serde(with)]` reads a field's value, which a unit variant doesn't have",
                ));
            }
            serde.takes_default(false, false)?;
            Ok(serde.rename.unwrap_or_else(|| {
                let name = variant.ident.unraw().to_string();
                match container.rename_all {
                    Some(rule) => rule.apply_to_variant(&name),
                    None => name,
                }
            }))
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let count = values.len();
    let ident = &input.ident;
    let name = ident.unraw().to_string();
    Ok(quote! {
        #[automatically_derived]
        impl ::thermite::ToSchema for #ident {
            fn schema() -> ::thermite::Schema {
                let values: [&str; #count] = [#(#values),*];
                ::thermite::Schema::enumeration(#name, values)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use syn::parse_quote;

    use super::*;
    use crate::model;

    fn expand_enum(input: &DeriveInput) -> syn::Result<TokenStream> {
        model::expand(input)
    }

    #[test]
    fn lists_each_variant_by_the_name_serde_reads() {
        let input = parse_quote! {
            #[serde(rename_all = "snake_case")]
            enum ModelName {
                AlexNet,
                #[serde(rename = "resnet")]
                ResNet,
                LeNet = 3,
            }
        };

        let expected = quote! {
            #[automatically_derived]
            impl ::thermite::ToSchema for ModelName {
                fn schema() -> ::thermite::Schema {
                    let values: [&str; 3usize] = ["alex_net", "resnet", "le_net"];
                    ::thermite::Schema::enumeration("ModelName", values)
                }
            }
        };
        assert_eq!(
            expand_enum(&input).unwrap().to_string(),
            expected.to_string()
        );
    }

    #[test]
    fn an_enum_without_variants_has_no_values() {
        let input = parse_quote!(
            enum Never {}
        );

        assert!(
            expand_enum(&input)
                .unwrap()
                .to_string()
                .contains("let values : [& str ; 0usize] = [] ;")
        );
    }

    #[test]
    fn rejects_variants_with_data_attributes_and_generics() {
        let tuple = parse_quote! {
            enum Shape { Circle(f64) }
        };
        let named = parse_quote! {
            enum Shape { Square { side: f64 } }
        };
        let model = parse_quote! {
            enum Shape { #[model(default)] Point }
        };
        let alias = parse_quote! {
            enum Shape { #[serde(alias = "dot")] Point }
        };
        let generic = parse_quote! {
            enum Shape<T> { Point }
        };
        let with = parse_quote! {
            enum Shape { #[serde(with = "time::serde::rfc3339")] Point }
        };
        let unit_only = "an enum deriving `Model` holds only unit variants, read as strings";

        assert_eq!(expand_enum(&tuple).unwrap_err().to_string(), unit_only);
        assert_eq!(expand_enum(&named).unwrap_err().to_string(), unit_only);
        assert_eq!(
            expand_enum(&model).unwrap_err().to_string(),
            "`#[model(...)]` goes on the fields of a struct, not on a variant"
        );
        assert_eq!(
            expand_enum(&alias).unwrap_err().to_string(),
            "`#[serde(alias)]` is not supported by `#[derive(Model)]`"
        );
        assert_eq!(
            expand_enum(&generic).unwrap_err().to_string(),
            "an enum deriving `Model` cannot be generic"
        );
        assert_eq!(
            expand_enum(&with).unwrap_err().to_string(),
            "`#[serde(with)]` reads a field's value, which a unit variant doesn't have"
        );
    }
}
