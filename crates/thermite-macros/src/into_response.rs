use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Error, Fields, LitInt, LitStr, parse_quote};

use crate::attributes_named;
use crate::route_arguments::Status;

const EXPECTED_STATUS: &str = "an error's status is a number from 400 to 599";
const EXPECTED_SETTING: &str = "expected `status` or `description`";

// what one variant, or the struct, answers
struct Answer {
    status: Status,
    description: Option<LitStr>,
}

impl Answer {
    fn read(attributes: &[Attribute], owner: Span, named: &str) -> syn::Result<Self> {
        let mut found = attributes_named(attributes, "response");
        let Some(attribute) = found.next() else {
            return Err(Error::new(
                owner,
                format!("{named} needs `#[response(status = ...)]` to say what it answers"),
            ));
        };
        if let Some(again) = found.next() {
            return Err(Error::new_spanned(
                again,
                "`#[response(...)]` is already given",
            ));
        }
        let mut status = None;
        let mut description = None;
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("status") {
                if status.is_some() {
                    return Err(meta.error("the status is already set"));
                }
                let number: LitInt = meta.value()?.parse()?;
                status = Some(error_status(&number)?);
            } else if meta.path.is_ident("description") {
                if description.is_some() {
                    return Err(meta.error("the description is already set"));
                }
                description = Some(meta.value()?.parse()?);
            } else {
                return Err(meta.error(EXPECTED_SETTING));
            }
            Ok(())
        })?;
        let Some(status) = status else {
            return Err(Error::new_spanned(
                attribute,
                "`#[response(...)]` needs a `status`",
            ));
        };
        Ok(Self {
            status,
            description,
        })
    }

    // the status's reason phrase unless described, such as `Not Found`
    fn listed(&self) -> TokenStream {
        let status = &self.status;
        let description = if let Some(description) = &self.description {
            quote!(#description)
        } else {
            quote! {
                ::core::option::Option::unwrap_or(
                    ::thermite::StatusCode::canonical_reason(&#status),
                    "Error",
                )
            }
        };
        quote!(::thermite::HttpError::response_description(#status, #description))
    }
}

fn error_status(literal: &LitInt) -> syn::Result<Status> {
    match literal.base10_parse::<u16>() {
        Ok(number) if (400..=599).contains(&number) => Ok(Status::Number(number)),
        _ => Err(Error::new(literal.span(), EXPECTED_STATUS)),
    }
}

// the attribute is registered for the derive, so the compiler would otherwise accept it on a field unread
fn refuse_on_fields(fields: &Fields) -> syn::Result<()> {
    match fields
        .iter()
        .find_map(|field| attributes_named(&field.attrs, "response").next())
    {
        Some(attribute) => Err(Error::new_spanned(
            attribute,
            "`#[response(...)]` goes on a variant or the struct, not on a field",
        )),
        None => Ok(()),
    }
}

pub(crate) fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let (answers, status) = match &input.data {
        Data::Struct(data) => {
            refuse_on_fields(&data.fields)?;
            let answer = Answer::read(&input.attrs, name.span(), &format!("`{name}`"))?;
            let status = &answer.status;
            let status = quote!(#status);
            (vec![answer], status)
        }
        Data::Enum(data) => {
            if let Some(attribute) = attributes_named(&input.attrs, "response").next() {
                return Err(Error::new_spanned(
                    attribute,
                    "on an enum, `#[response(...)]` goes on each variant",
                ));
            }
            if data.variants.is_empty() {
                return Err(Error::new(
                    name.span(),
                    "`IntoResponse` needs a variant to answer with",
                ));
            }
            let mut answers = Vec::new();
            let mut arms = Vec::new();
            for variant in &data.variants {
                refuse_on_fields(&variant.fields)?;
                let variant_name = &variant.ident;
                let answer = Answer::read(
                    &variant.attrs,
                    variant_name.span(),
                    &format!("the variant `{variant_name}`"),
                )?;
                let status = &answer.status;
                arms.push(quote!(Self::#variant_name { .. } => #status));
                answers.push(answer);
            }
            (answers, quote!(match &self { #(#arms),* }))
        }
        Data::Union(_) => {
            return Err(Error::new(
                name.span(),
                "`IntoResponse` can only be derived for a struct or an enum",
            ));
        }
    };
    let listed = answers.iter().map(Answer::listed);
    // stated, so a type that is not such an error is reported for what it lacks
    let mut generics = input.generics.clone();
    generics.make_where_clause().predicates.push(parse_quote!(
        Self: ::std::error::Error + ::core::marker::Send + ::core::marker::Sync + 'static
    ));
    let (impl_generics, type_generics, where_clause) = generics.split_for_impl();
    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::thermite::IntoResponse for #name #type_generics #where_clause {
            fn describe() -> ::std::vec::Vec<::thermite::ResponseDescription> {
                ::std::vec![#(#listed),*]
            }

            fn into_response(self) -> ::thermite::Response {
                let status = #status;
                // a server error's message may tell what the client shouldn't know, so only the status's name is sent
                let detail = if ::thermite::StatusCode::is_server_error(&status) {
                    ::std::string::ToString::to_string(::core::option::Option::unwrap_or(
                        ::thermite::StatusCode::canonical_reason(&status),
                        "Internal Server Error",
                    ))
                } else {
                    ::std::string::ToString::to_string(&self)
                };
                ::thermite::HttpError::new(status, detail).into_response_for(self)
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use quote::quote;

    use super::*;

    fn expanded(input: TokenStream) -> String {
        expand(&syn::parse2(input).unwrap()).unwrap().to_string()
    }

    fn error(input: TokenStream) -> String {
        expand(&syn::parse2(input).unwrap())
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn answers_each_variant_with_its_status() {
        let expanded = expanded(quote! {
            enum ItemError {
                #[response(status = 404)]
                NotFound,
                #[response(status = 409, description = "Name taken")]
                Taken(String),
                #[response(status = 500)]
                Broken { reason: String },
            }
        });

        assert!(
            expanded.contains("Self :: NotFound { .. } =>"),
            "{expanded}"
        );
        assert!(expanded.contains("Self :: Taken { .. } =>"), "{expanded}");
        assert!(expanded.contains("Self :: Broken { .. } =>"), "{expanded}");
        assert!(expanded.contains("from_u16 (409u16)"), "{expanded}");
        assert!(expanded.contains(r#""Name taken""#), "{expanded}");
        assert!(expanded.contains("canonical_reason"), "{expanded}");
        assert!(expanded.contains("into_response_for (self)"), "{expanded}");
    }

    #[test]
    fn answers_a_struct_with_the_status_on_the_type() {
        let expanded = expanded(quote! {
            #[response(status = 403, description = "Not the owner")]
            struct NotOwner<T>(T);
        });

        assert!(
            expanded.contains("impl < T > :: thermite :: IntoResponse for NotOwner < T >"),
            "{expanded}"
        );
        assert!(!expanded.contains("match & self"), "{expanded}");
        assert!(expanded.contains(r#""Not the owner""#), "{expanded}");
    }

    #[test]
    fn refuses_a_variant_without_a_status() {
        assert_eq!(
            error(quote! {
                enum ItemError {
                    #[response(status = 404)]
                    NotFound,
                    Taken,
                }
            }),
            "the variant `Taken` needs `#[response(status = ...)]` to say what it answers"
        );
        assert_eq!(
            error(quote!(
                struct Missing;
            )),
            "`Missing` needs `#[response(status = ...)]` to say what it answers"
        );
        assert_eq!(
            error(quote! {
                #[response(description = "Gone")]
                struct Gone;
            }),
            "`#[response(...)]` needs a `status`"
        );
    }

    #[test]
    fn refuses_a_status_that_is_not_an_error() {
        for status in [quote!(399), quote!(600), quote!(200), quote!(70000)] {
            assert_eq!(
                error(quote! {
                    #[response(status = #status)]
                    struct Fine;
                }),
                EXPECTED_STATUS
            );
        }
        let edges = [quote!(400), quote!(599)].map(|status| {
            expanded(quote! {
                #[response(status = #status)]
                struct Edge;
            })
        });
        assert!(edges[0].contains("from_u16 (400u16)"));
        assert!(edges[1].contains("from_u16 (599u16)"));
    }

    #[test]
    fn refuses_settings_given_twice_or_unknown() {
        let cases = [
            (
                quote! {
                    #[response(status = 404, status = 410)]
                    struct Gone;
                },
                "the status is already set",
            ),
            (
                quote! {
                    #[response(status = 404, description = "a", description = "b")]
                    struct Gone;
                },
                "the description is already set",
            ),
            (
                quote! {
                    #[response(status = 404, headers = "x")]
                    struct Gone;
                },
                EXPECTED_SETTING,
            ),
            (
                quote! {
                    #[response(status = 404)]
                    #[response(status = 410)]
                    struct Gone;
                },
                "`#[response(...)]` is already given",
            ),
        ];

        for (input, expected) in cases {
            assert_eq!(error(input), expected);
        }
    }

    #[test]
    fn refuses_the_attribute_on_a_field() {
        let expected = "`#[response(...)]` goes on a variant or the struct, not on a field";

        assert_eq!(
            error(quote! {
                #[response(status = 404)]
                struct Missing {
                    #[response(status = 410)]
                    name: String,
                }
            }),
            expected
        );
        assert_eq!(
            error(quote! {
                enum ItemError {
                    #[response(status = 404)]
                    NotFound(#[response(status = 410)] String),
                }
            }),
            expected
        );
    }

    #[test]
    fn requires_the_type_to_be_an_error_that_crosses_threads() {
        let expanded = expanded(quote! {
            #[response(status = 404)]
            struct Missing<T>(T);
        });

        assert!(
            expanded.contains(
                "where Self : :: std :: error :: Error + :: core :: marker :: Send + :: core :: marker :: Sync + 'static"
            ),
            "{expanded}"
        );
    }

    #[test]
    fn sends_a_server_error_by_its_status_name_only() {
        let expanded = expanded(quote! {
            #[response(status = 503)]
            struct Down;
        });

        assert!(
            expanded.contains("is_server_error (& status)"),
            "{expanded}"
        );
        assert!(
            expanded.contains(r#""Internal Server Error""#),
            "{expanded}"
        );
    }

    #[test]
    fn refuses_an_enum_status_on_the_type_or_an_enum_without_variants() {
        assert_eq!(
            error(quote! {
                #[response(status = 404)]
                enum ItemError {
                    #[response(status = 404)]
                    NotFound,
                }
            }),
            "on an enum, `#[response(...)]` goes on each variant"
        );
        assert_eq!(
            error(quote!(
                enum Never {}
            )),
            "`IntoResponse` needs a variant to answer with"
        );
        assert_eq!(
            error(quote!(
                union Both {
                    a: u8,
                }
            )),
            "`IntoResponse` can only be derived for a struct or an enum"
        );
    }
}
