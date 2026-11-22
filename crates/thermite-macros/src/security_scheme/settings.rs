use proc_macro2::TokenStream;
use quote::quote;
use syn::meta::ParseNestedMeta;
use syn::punctuated::Punctuated;
use syn::{DeriveInput, Error, Ident, LitStr, Token, parenthesized};

use crate::attributes_named;

pub(super) const SCHEMES: &str = "`api_key`, `http_basic`, `http_bearer`, `oauth2_password`, `oauth2_authorization_code` or `open_id_connect`";

const OAUTH2: [&str; 2] = ["oauth2_password", "oauth2_authorization_code"];

pub(super) enum Kind {
    ApiKey {
        location: TokenStream,
        name: LitStr,
    },
    HttpBasic {
        realm: Option<LitStr>,
    },
    HttpBearer {
        bearer_format: Option<LitStr>,
    },
    // the authorization code flow when there is an authorization URL, else the password flow
    OAuth2 {
        authorization_url: Option<LitStr>,
        token_url: LitStr,
        refresh_url: Option<LitStr>,
        scopes: Vec<(LitStr, LitStr)>,
    },
    OpenIdConnect {
        url: LitStr,
    },
}

// each setting keeps the name it was written with, to point errors at it
#[derive(Default)]
pub(super) struct Settings {
    scheme: Option<Ident>,
    // with the ApiKeyLocation it stands for
    location: Option<(Ident, TokenStream, LitStr)>,
    token_url: Option<(Ident, LitStr)>,
    authorization_url: Option<(Ident, LitStr)>,
    refresh_url: Option<(Ident, LitStr)>,
    scopes: Option<(Ident, Vec<(LitStr, LitStr)>)>,
    realm: Option<(Ident, LitStr)>,
    bearer_format: Option<(Ident, LitStr)>,
    open_id_connect_url: Option<(Ident, LitStr)>,
    pub(super) scheme_name: Option<LitStr>,
    pub(super) description: Option<LitStr>,
}

impl Settings {
    pub(super) fn read(input: &DeriveInput) -> syn::Result<Self> {
        let mut settings = Self::default();
        for attribute in attributes_named(&input.attrs, "security") {
            attribute.parse_nested_meta(|meta| settings.read_one(&meta))?;
        }
        Ok(settings)
    }

    fn read_one(&mut self, meta: &ParseNestedMeta<'_>) -> syn::Result<()> {
        let Some(ident) = meta.path.get_ident().cloned() else {
            return Err(meta.error(unknown_setting()));
        };
        match ident.to_string().as_str() {
            "api_key"
            | "http_basic"
            | "http_bearer"
            | "oauth2_password"
            | "oauth2_authorization_code"
            | "open_id_connect" => {
                if meta.input.peek(Token![=]) {
                    return Err(meta.error(format!("`{ident}` takes no value")));
                }
                if let Some(scheme) = &self.scheme {
                    return Err(meta.error(format!("the scheme is already `{scheme}`")));
                }
                self.scheme = Some(ident);
            }
            "header" | "query" | "cookie" => {
                if let Some((location, ..)) = &self.location {
                    return Err(meta.error(format!("the key is already read from the {location}")));
                }
                let variant = match ident.to_string().as_str() {
                    "header" => quote!(Header),
                    "query" => quote!(Query),
                    _ => quote!(Cookie),
                };
                let location = quote!(::thermite::ApiKeyLocation::#variant);
                self.location = Some((ident, location, meta.value()?.parse()?));
            }
            "scopes" => {
                if self.scopes.is_some() {
                    return Err(meta.error("the scopes are already listed"));
                }
                let content;
                parenthesized!(content in meta.input);
                let scopes = Punctuated::<Scope, Token![,]>::parse_terminated(&content)?;
                if scopes.is_empty() {
                    return Err(meta.error("`scopes(...)` lists no scope"));
                }
                let scopes = scopes
                    .into_iter()
                    .map(|scope| (scope.name, scope.description))
                    .collect();
                self.scopes = Some((ident, scopes));
            }
            "token_url" => set_once(&mut self.token_url, meta, ident)?,
            "authorization_url" => set_once(&mut self.authorization_url, meta, ident)?,
            "refresh_url" => set_once(&mut self.refresh_url, meta, ident)?,
            "realm" => set_once(&mut self.realm, meta, ident)?,
            "bearer_format" => set_once(&mut self.bearer_format, meta, ident)?,
            "open_id_connect_url" => set_once(&mut self.open_id_connect_url, meta, ident)?,
            "scheme_name" => set_once(&mut self.scheme_name, meta, ident)?,
            "description" => set_once(&mut self.description, meta, ident)?,
            _ => return Err(meta.error(unknown_setting())),
        }
        Ok(())
    }

    pub(super) fn kind(&self, target: &Ident) -> syn::Result<Kind> {
        let Some(scheme) = &self.scheme else {
            return Err(Error::new(
                target.span(),
                format!("add `#[security(...)]` naming a scheme: {SCHEMES}"),
            ));
        };
        let scheme_text = scheme.to_string();
        let located = self.location.as_ref().map(|(ident, ..)| ident);
        only_for(located, &scheme_text, &["api_key"])?;
        let oauth2_settings = [
            self.token_url.as_ref().map(|(ident, _)| ident),
            self.refresh_url.as_ref().map(|(ident, _)| ident),
            self.scopes.as_ref().map(|(ident, _)| ident),
        ];
        for setting in oauth2_settings {
            only_for(setting, &scheme_text, &OAUTH2)?;
        }
        let single_scheme_settings = [
            (&self.authorization_url, "oauth2_authorization_code"),
            (&self.realm, "http_basic"),
            (&self.bearer_format, "http_bearer"),
            (&self.open_id_connect_url, "open_id_connect"),
        ];
        for (setting, allowed) in single_scheme_settings {
            only_for(
                setting.as_ref().map(|(ident, _)| ident),
                &scheme_text,
                &[allowed],
            )?;
        }
        let needs = |setting: &Option<(Ident, LitStr)>, name: &str| {
            setting
                .as_ref()
                .map(|(_, value)| value.clone())
                .ok_or_else(|| Error::new(scheme.span(), format!("`{scheme}` needs `{name}`")))
        };
        let value =
            |setting: &Option<(Ident, LitStr)>| setting.as_ref().map(|(_, value)| value.clone());
        Ok(match scheme_text.as_str() {
            "api_key" => {
                let (_, location, name) = self.location.as_ref().ok_or_else(|| {
                    Error::new(
                        scheme.span(),
                        "`api_key` needs `header`, `query` or `cookie` with the key's name",
                    )
                })?;
                Kind::ApiKey {
                    location: location.clone(),
                    name: name.clone(),
                }
            }
            "http_basic" => Kind::HttpBasic {
                realm: value(&self.realm),
            },
            "http_bearer" => Kind::HttpBearer {
                bearer_format: value(&self.bearer_format),
            },
            "open_id_connect" => Kind::OpenIdConnect {
                url: needs(&self.open_id_connect_url, "open_id_connect_url")?,
            },
            authorization_code_or_password => Kind::OAuth2 {
                authorization_url: match authorization_code_or_password {
                    "oauth2_authorization_code" => {
                        Some(needs(&self.authorization_url, "authorization_url")?)
                    }
                    _ => None,
                },
                token_url: needs(&self.token_url, "token_url")?,
                refresh_url: value(&self.refresh_url),
                scopes: self
                    .scopes
                    .as_ref()
                    .map(|(_, scopes)| scopes.clone())
                    .unwrap_or_default(),
            },
        })
    }
}

// `"items" = "Read items."` in `scopes(...)`
struct Scope {
    name: LitStr,
    description: LitStr,
}

impl syn::parse::Parse for Scope {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![=]>()?;
        let description = input.parse()?;
        Ok(Self { name, description })
    }
}

fn only_for(setting: Option<&Ident>, scheme: &str, allowed: &[&str]) -> syn::Result<()> {
    match setting {
        Some(setting) if !allowed.contains(&scheme) => {
            let schemes = allowed
                .iter()
                .map(|allowed| format!("`{allowed}`"))
                .collect::<Vec<_>>()
                .join(" and ");
            Err(Error::new(
                setting.span(),
                format!("`{setting}` is only for {schemes}"),
            ))
        }
        _ => Ok(()),
    }
}

// a slot holding the setting's name too, or only its value
trait Slot {
    fn make(ident: Ident, value: LitStr) -> Self;
}

impl Slot for (Ident, LitStr) {
    fn make(ident: Ident, value: LitStr) -> Self {
        (ident, value)
    }
}

impl Slot for LitStr {
    fn make(_: Ident, value: LitStr) -> Self {
        value
    }
}

fn set_once<T: Slot>(
    slot: &mut Option<T>,
    meta: &ParseNestedMeta<'_>,
    ident: Ident,
) -> syn::Result<()> {
    if slot.is_some() {
        return Err(meta.error(format!("`{ident}` is already set")));
    }
    *slot = Some(T::make(ident, meta.value()?.parse()?));
    Ok(())
}

pub(super) fn unknown_setting() -> String {
    format!(
        "expected a scheme, {SCHEMES}, or one of `header`, `query`, `cookie`, `token_url`, `authorization_url`, `refresh_url`, `scopes`, `realm`, `bearer_format`, `open_id_connect_url`, `scheme_name` and `description`"
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use syn::parse_quote;

    use super::super::expand;
    use super::*;

    fn error(input: &DeriveInput) -> String {
        expand(input).unwrap_err().to_string()
    }

    #[test]
    fn names_what_is_missing() {
        let cases: [(DeriveInput, String); 6] = [
            (
                parse_quote!(
                    #[security(description = "x")]
                    struct Token(String);
                ),
                format!("add `#[security(...)]` naming a scheme: {SCHEMES}"),
            ),
            (
                parse_quote!(
                    #[security(api_key)]
                    struct Key(String);
                ),
                "`api_key` needs `header`, `query` or `cookie` with the key's name".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_password)]
                    struct Token(String);
                ),
                "`oauth2_password` needs `token_url`".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_authorization_code, token_url = "token")]
                    struct Token(String);
                ),
                "`oauth2_authorization_code` needs `authorization_url`".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_authorization_code, authorization_url = "authorize")]
                    struct Token(String);
                ),
                "`oauth2_authorization_code` needs `token_url`".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(open_id_connect)]
                    struct Authorization(String);
                ),
                "`open_id_connect` needs `open_id_connect_url`".to_owned(),
            ),
        ];

        for (input, message) in cases {
            assert_eq!(error(&input), message);
        }
    }

    #[test]
    fn rejects_settings_of_another_scheme() {
        let cases: [(DeriveInput, &str); 8] = [
            (
                parse_quote!(
                    #[security(http_basic, header = "x-key")]
                    struct Key(String);
                ),
                "`header` is only for `api_key`",
            ),
            (
                parse_quote!(
                    #[security(http_bearer, token_url = "token")]
                    struct Token(String);
                ),
                "`token_url` is only for `oauth2_password` and `oauth2_authorization_code`",
            ),
            (
                parse_quote!(
                    #[security(http_bearer, refresh_url = "refresh")]
                    struct Token(String);
                ),
                "`refresh_url` is only for `oauth2_password` and `oauth2_authorization_code`",
            ),
            (
                parse_quote!(
                    #[security(open_id_connect, open_id_connect_url = "url", scopes("a" = "b"))]
                    struct Token(String);
                ),
                "`scopes` is only for `oauth2_password` and `oauth2_authorization_code`",
            ),
            (
                parse_quote!(
                    #[security(oauth2_password, token_url = "token", authorization_url = "a")]
                    struct Token(String);
                ),
                "`authorization_url` is only for `oauth2_authorization_code`",
            ),
            (
                parse_quote!(
                    #[security(http_bearer, realm = "simple")]
                    struct Token(String);
                ),
                "`realm` is only for `http_basic`",
            ),
            (
                parse_quote!(
                    #[security(http_basic, bearer_format = "JWT")]
                    struct Admin(String);
                ),
                "`bearer_format` is only for `http_bearer`",
            ),
            (
                parse_quote!(
                    #[security(http_bearer, open_id_connect_url = "url")]
                    struct Token(String);
                ),
                "`open_id_connect_url` is only for `open_id_connect`",
            ),
        ];

        for (input, message) in cases {
            assert_eq!(error(&input), message);
        }
    }

    #[test]
    fn rejects_settings_written_wrong() {
        let cases: [(DeriveInput, String); 11] = [
            (
                parse_quote!(
                    #[security(http_basic, http_bearer)]
                    struct Token(String);
                ),
                "the scheme is already `http_basic`".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(http_basic = "x")]
                    struct Token(String);
                ),
                "`http_basic` takes no value".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(api_key, header = "a", query = "b")]
                    struct Key(String);
                ),
                "the key is already read from the header".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(http_basic, scheme_name = "a", scheme_name = "b")]
                    struct Admin(String);
                ),
                "`scheme_name` is already set".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(http_basic, realm = "a", realm = "b")]
                    struct Admin(String);
                ),
                "`realm` is already set".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_password, token_url = "t", scopes("a" = "b"), scopes("c" = "d"))]
                    struct Token(String);
                ),
                "the scopes are already listed".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_password, token_url = "t", scopes())]
                    struct Token(String);
                ),
                "`scopes(...)` lists no scope".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(oauth2_password, token_url = "t", scopes("a"))]
                    struct Token(String);
                ),
                "expected `=`".to_owned(),
            ),
            (
                parse_quote!(
                    #[security(http_basic, digest = "a")]
                    struct Admin(String);
                ),
                unknown_setting(),
            ),
            (
                parse_quote!(
                    #[security(thermite::http_basic)]
                    struct Admin(String);
                ),
                unknown_setting(),
            ),
            (
                parse_quote!(
                    #[security(http_basic, description = 1)]
                    struct Admin(String);
                ),
                "expected string literal".to_owned(),
            ),
        ];

        for (input, message) in cases {
            assert_eq!(error(&input), message);
        }
    }
}
