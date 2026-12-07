mod settings;

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error, Fields};

use settings::{Kind, Settings};

const NEWTYPE_ONLY: &str = "`SecurityScheme` can only be derived for a struct with one unnamed field, like `struct Token(String)`";

pub(crate) fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let field_type = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => &fields.unnamed[0].ty,
            _ => return Err(Error::new(name.span(), NEWTYPE_ONLY)),
        },
        _ => return Err(Error::new(name.span(), NEWTYPE_ONLY)),
    };
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "`SecurityScheme` cannot be derived for a generic struct",
        ));
    }
    let settings = Settings::read(input)?;
    let kind = settings.kind(name)?;
    let mut scheme = describe(&kind);
    if let Some(scheme_name) = &settings.scheme_name {
        scheme.extend(quote!(.with_scheme_name(#scheme_name)));
    }
    if let Some(description) = &settings.description {
        scheme.extend(quote!(.with_description(#description)));
    }
    // spanned to the field, so credentials of the wrong type are reported there
    let wrap = quote_spanned!(field_type.span()=> Self(credentials));
    let authenticate = match &kind {
        Kind::ApiKey { location, name } => {
            quote!(::thermite::read_api_key(request, #location, #name))
        }
        Kind::HttpBasic { .. } => quote!(::thermite::read_basic_credentials(request)),
        Kind::HttpBearer { .. } => quote!(::thermite::read_bearer_credentials(request)),
        Kind::OAuth2 { .. } => quote!(::thermite::read_bearer_token(request)),
        Kind::OpenIdConnect { .. } => quote!(::thermite::read_authorization(request)),
    };
    let authenticate = quote!(#authenticate.map(|found| found.map(|credentials| #wrap)));
    Ok(quote! {
        #[automatically_derived]
        impl ::thermite::SecurityScheme for #name {
            fn scheme() -> ::thermite::SecuritySchemeDescription {
                #scheme
            }

            fn authenticate(
                request: &::thermite::Request,
            ) -> ::std::result::Result<::std::option::Option<Self>, ::thermite::InvalidCredentials> {
                #authenticate
            }
        }

        #[automatically_derived]
        impl ::thermite::FromRequest for #name {
            type Rejection = ::thermite::NotAuthenticated;

            fn describe(description: ::thermite::RouteDescription) -> ::thermite::RouteDescription {
                description.security(<Self as ::thermite::SecurityScheme>::scheme())
            }

            fn from_request(
                request: &::thermite::Request,
                _: &::thermite::Arguments,
            ) -> impl ::std::future::Future<
                Output = ::std::result::Result<Self, ::thermite::NotAuthenticated>,
            > + ::std::marker::Send {
                ::std::future::ready(<Self as ::thermite::SecurityScheme>::require(request))
            }
        }

        // like `auto_error=False`, missing credentials are none, while invalid ones are still refused
        #[automatically_derived]
        impl ::thermite::OptionalFromRequest for #name {
            type Rejection = ::thermite::HttpError;

            fn describe_optional(
                description: ::thermite::RouteDescription,
            ) -> ::thermite::RouteDescription {
                description.security(<Self as ::thermite::SecurityScheme>::scheme())
            }

            fn from_request_optional(
                request: &::thermite::Request,
                _: &::thermite::Arguments,
            ) -> impl ::std::future::Future<
                Output = ::std::result::Result<
                    ::std::option::Option<Self>,
                    ::thermite::HttpError,
                >,
            > + ::std::marker::Send {
                ::std::future::ready(
                    <Self as ::thermite::SecurityScheme>::authenticate(request).map_err(
                        |_: ::thermite::InvalidCredentials| {
                            <Self as ::thermite::SecurityScheme>::scheme().not_authenticated()
                        },
                    ),
                )
            }
        }
    })
}

fn describe(kind: &Kind) -> TokenStream {
    let description = quote!(::thermite::SecuritySchemeDescription);
    match kind {
        Kind::ApiKey { location, name } => quote!(#description::api_key(#location, #name)),
        Kind::HttpBasic { realm: None } => quote!(#description::http_basic()),
        Kind::HttpBasic { realm: Some(realm) } => {
            quote!(#description::http_basic_with_realm(#realm))
        }
        Kind::HttpBearer {
            bearer_format: None,
        } => quote!(#description::http_bearer()),
        Kind::HttpBearer {
            bearer_format: Some(bearer_format),
        } => quote!(#description::http_bearer_with_format(#bearer_format)),
        Kind::OAuth2 {
            authorization_url,
            token_url,
            refresh_url,
            scopes,
        } => {
            let mut flow = if let Some(authorization_url) = authorization_url {
                quote!(::thermite::OAuth2Flow::authorization_code(#authorization_url, #token_url))
            } else {
                quote!(::thermite::OAuth2Flow::password(#token_url))
            };
            if let Some(refresh_url) = refresh_url {
                flow.extend(quote!(.with_refresh_url(#refresh_url)));
            }
            for (scope, scope_description) in scopes {
                flow.extend(quote!(.with_scope(#scope, #scope_description)));
            }
            quote!(#description::oauth2(#flow))
        }
        Kind::OpenIdConnect { url } => quote!(#description::open_id_connect(#url)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use syn::parse_quote;

    use super::*;

    fn expanded(input: &DeriveInput) -> String {
        expand(input).unwrap().to_string()
    }

    fn error(input: &DeriveInput) -> String {
        expand(input).unwrap_err().to_string()
    }

    #[test]
    fn describes_and_reads_each_kind_of_scheme() {
        let cases: [(DeriveInput, &str, &str); 10] = [
            (
                parse_quote!(
                    #[security(api_key, header = "x-key")]
                    struct Key(String);
                ),
                r#"api_key (:: thermite :: ApiKeyLocation :: Header , "x-key")"#,
                r#"read_api_key (request , :: thermite :: ApiKeyLocation :: Header , "x-key")"#,
            ),
            (
                parse_quote!(
                    #[security(api_key, query = "key")]
                    struct Key(String);
                ),
                "ApiKeyLocation :: Query",
                "read_api_key",
            ),
            (
                parse_quote!(
                    #[security(api_key, cookie = "session")]
                    struct Key(String);
                ),
                "ApiKeyLocation :: Cookie",
                "read_api_key",
            ),
            (
                parse_quote!(
                    #[security(http_basic)]
                    struct Admin(Credentials);
                ),
                "http_basic ()",
                "read_basic_credentials (request) . map (| found | found . map",
            ),
            (
                parse_quote!(
                    #[security(http_basic, realm = "simple")]
                    struct Admin(Credentials);
                ),
                r#"http_basic_with_realm ("simple")"#,
                "read_basic_credentials (request)",
            ),
            (
                parse_quote!(
                    #[security(http_bearer)]
                    struct Bearer(Credentials);
                ),
                "http_bearer ()",
                "read_bearer_credentials (request)",
            ),
            (
                parse_quote!(
                    #[security(http_bearer, bearer_format = "JWT")]
                    struct Bearer(Credentials);
                ),
                r#"http_bearer_with_format ("JWT")"#,
                "read_bearer_credentials (request)",
            ),
            (
                parse_quote!(
                    #[security(oauth2_password, token_url = "token")]
                    struct Token(String);
                ),
                r#"oauth2 (:: thermite :: OAuth2Flow :: password ("token"))"#,
                "read_bearer_token (request)",
            ),
            (
                parse_quote!(
                    #[security(
                        oauth2_authorization_code,
                        authorization_url = "authorize",
                        token_url = "token"
                    )]
                    struct Token(String);
                ),
                r#"oauth2 (:: thermite :: OAuth2Flow :: authorization_code ("authorize" , "token"))"#,
                "read_bearer_token (request)",
            ),
            (
                parse_quote!(
                    #[security(open_id_connect, open_id_connect_url = "https://example.com")]
                    struct Authorization(String);
                ),
                r#"open_id_connect ("https://example.com")"#,
                "read_authorization (request)",
            ),
        ];

        for (input, scheme, reader) in cases {
            let expanded = expanded(&input);
            assert!(expanded.contains(scheme), "{expanded}");
            assert!(expanded.contains(reader), "{expanded}");
            assert!(
                expanded.contains("type Rejection = :: thermite :: NotAuthenticated"),
                "{expanded}"
            );
            assert!(
                expanded.contains("impl :: thermite :: OptionalFromRequest for"),
                "{expanded}"
            );
        }
    }

    #[test]
    fn gives_an_oauth2_flow_its_refresh_url_and_scopes_in_order() {
        let input = parse_quote! {
            #[security(oauth2_password, token_url = "token", refresh_url = "refresh")]
            #[security(scopes("me" = "Read me.", "items" = "Read items."))]
            struct Token(String);
        };

        assert!(expanded(&input).contains(
            r#"password ("token") . with_refresh_url ("refresh") . with_scope ("me" , "Read me.") . with_scope ("items" , "Read items.")"#
        ));
    }

    #[test]
    fn renames_and_describes_the_scheme_across_attributes() {
        let input = parse_quote! {
            #[security(http_basic, scheme_name = "Admin")]
            #[security(description = "For the admin pages")]
            struct Admin(Credentials);
        };

        assert!(expanded(&input).contains(
            r#"http_basic () . with_scheme_name ("Admin") . with_description ("For the admin pages")"#
        ));
    }

    #[test]
    fn rejects_anything_but_a_newtype() {
        let inputs: [DeriveInput; 4] = [
            parse_quote!(
                #[security(http_basic)]
                struct Pair(String, String);
            ),
            parse_quote!(
                #[security(http_basic)]
                struct Named {
                    token: String,
                }
            ),
            parse_quote!(
                #[security(http_basic)]
                struct Unit;
            ),
            parse_quote!(
                #[security(http_basic)]
                enum Choice {
                    Token(String),
                }
            ),
        ];

        for input in inputs {
            assert_eq!(error(&input), NEWTYPE_ONLY);
        }
    }

    #[test]
    fn rejects_a_generic_struct() {
        let input = parse_quote!(
            #[security(http_basic)]
            struct Admin<T>(T);
        );

        assert_eq!(
            error(&input),
            "`SecurityScheme` cannot be derived for a generic struct"
        );
    }
}
