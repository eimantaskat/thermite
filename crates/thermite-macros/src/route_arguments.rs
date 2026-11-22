use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
    Error, Expr, ExprLit, Ident, Lit, LitInt, LitStr, Path, Token, Type, parenthesized, token,
};

pub(crate) const EXPECTED_SETTING: &str =
    "expected `status = ...`, `responses(...)`, `dependencies(...)` or `scopes(...)`";
const EXPECTED_STATUS: &str = "a status is a number from 100 to 999";

// what a route attribute takes: `"/items", status = 201, responses(404 = "Item not found"), dependencies(Key), scopes("items")`
pub(crate) struct RouteArguments {
    pub(crate) path: LitStr,
    pub(crate) status: Option<Status>,
    pub(crate) responses: Vec<ListedResponse>,
    pub(crate) dependencies: Vec<Type>,
    pub(crate) scopes: Vec<LitStr>,
    // where the first status or response is, for an error on a route that answers none
    pub(crate) first_response_setting: Option<Span>,
}

pub(crate) enum Status {
    Number(u16),
    Expression(Expr),
}

pub(crate) struct ListedResponse {
    pub(crate) status: Status,
    pub(crate) description: LitStr,
    pub(crate) body: Option<Type>,
}

impl Parse for RouteArguments {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut arguments = Self {
            path: input.parse()?,
            status: None,
            responses: Vec::new(),
            dependencies: Vec::new(),
            scopes: Vec::new(),
            first_response_setting: None,
        };
        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let name: Ident = input
                .parse()
                .map_err(|error| Error::new(error.span(), EXPECTED_SETTING))?;
            if name == "dependencies" {
                if !arguments.dependencies.is_empty() {
                    return Err(Error::new(
                        name.span(),
                        "the dependencies are already listed",
                    ));
                }
                let content;
                parenthesized!(content in input);
                let dependencies = Punctuated::<Type, Token![,]>::parse_terminated(&content)?;
                if dependencies.is_empty() {
                    return Err(Error::new(
                        name.span(),
                        "`dependencies(...)` lists no dependency",
                    ));
                }
                arguments.dependencies = dependencies.into_iter().collect();
                continue;
            }
            if name == "scopes" {
                if !arguments.scopes.is_empty() {
                    return Err(Error::new(name.span(), "the scopes are already listed"));
                }
                let content;
                parenthesized!(content in input);
                let scopes = Punctuated::<LitStr, Token![,]>::parse_terminated(&content)?;
                if scopes.is_empty() {
                    return Err(Error::new(name.span(), "`scopes(...)` lists no scope"));
                }
                arguments.scopes = scopes.into_iter().collect();
                continue;
            }
            arguments.first_response_setting.get_or_insert(name.span());
            if name == "status" {
                if arguments.status.is_some() {
                    return Err(Error::new(name.span(), "the status is already set"));
                }
                input.parse::<Token![=]>()?;
                arguments.status = Some(status(input.parse()?)?);
            } else if name == "responses" {
                if !arguments.responses.is_empty() {
                    return Err(Error::new(name.span(), "the responses are already listed"));
                }
                let content;
                parenthesized!(content in input);
                let responses =
                    Punctuated::<ListedResponse, Token![,]>::parse_terminated(&content)?;
                if responses.is_empty() {
                    return Err(Error::new(
                        name.span(),
                        "`responses(...)` lists no response",
                    ));
                }
                arguments.responses = responses.into_iter().collect();
            } else {
                return Err(Error::new(name.span(), EXPECTED_SETTING));
            }
        }
        Ok(arguments)
    }
}

impl Parse for ListedResponse {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let status = if input.peek(LitInt) {
            number(&input.parse()?)?
        } else {
            Status::Expression(Expr::Path(syn::ExprPath {
                attrs: Vec::new(),
                qself: None,
                path: input.parse::<Path>()?,
            }))
        };
        input.parse::<Token![=]>()?;
        if !input.peek(token::Paren) {
            return Ok(Self {
                status,
                description: input.parse()?,
                body: None,
            });
        }
        let content;
        parenthesized!(content in input);
        let description = content.parse()?;
        content.parse::<Token![,]>()?;
        let body = content.parse()?;
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
        if !content.is_empty() {
            return Err(content.error("expected `(\"description\", Body)`"));
        }
        Ok(Self {
            status,
            description,
            body: Some(body),
        })
    }
}

fn status(expression: Expr) -> syn::Result<Status> {
    match expression {
        Expr::Lit(ExprLit {
            lit: Lit::Int(number_literal),
            ..
        }) => number(&number_literal),
        expression => Ok(Status::Expression(expression)),
    }
}

fn number(literal: &LitInt) -> syn::Result<Status> {
    match literal.base10_parse::<u16>() {
        Ok(number) if (100..=999).contains(&number) => Ok(Status::Number(number)),
        _ => Err(Error::new(literal.span(), EXPECTED_STATUS)),
    }
}

impl ToTokens for Status {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            // the attribute checked the number, so the fallback is never taken
            Self::Number(number) => tokens.extend(quote! {
                const {
                    match ::thermite::StatusCode::from_u16(#number) {
                        ::core::result::Result::Ok(status) => status,
                        ::core::result::Result::Err(_) => ::thermite::StatusCode::OK,
                    }
                }
            }),
            Self::Expression(expression) => expression.to_tokens(tokens),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn arguments(tokens: TokenStream) -> RouteArguments {
        syn::parse2(tokens).unwrap()
    }

    fn error(tokens: TokenStream) -> String {
        syn::parse2::<RouteArguments>(tokens)
            .err()
            .unwrap()
            .to_string()
    }

    fn shown(tokens: impl ToTokens) -> String {
        tokens.to_token_stream().to_string()
    }

    #[test]
    fn reads_the_path_alone_with_or_without_a_trailing_comma() {
        for tokens in [quote!("/items"), quote!("/items",)] {
            let arguments = arguments(tokens);

            assert_eq!(arguments.path.value(), "/items");
            assert!(arguments.status.is_none());
            assert!(arguments.responses.is_empty());
            assert_eq!(arguments.dependencies.len(), 0);
            assert_eq!(arguments.scopes.len(), 0);
            assert!(arguments.first_response_setting.is_none());
        }
    }

    #[test]
    fn reads_a_status_as_a_number_or_an_expression() {
        let number = arguments(quote!("/items", status = 201)).status.unwrap();
        let constant = arguments(quote!("/items", status = StatusCode::CREATED))
            .status
            .unwrap();

        assert!(matches!(number, Status::Number(201)));
        assert!(shown(number).contains("from_u16 (201u16)"));
        assert_eq!(shown(constant), "StatusCode :: CREATED");
    }

    #[test]
    fn reads_responses_with_and_without_a_body() {
        let arguments = arguments(quote!(
            "/items/{item_id}",
            responses(
                404 = "Item not found",
                StatusCode::CONFLICT = ("Taken", Conflict),
            ),
            status = 200,
        ));

        assert_eq!(arguments.responses.len(), 2);
        let (missing, taken) = (&arguments.responses[0], &arguments.responses[1]);
        assert!(matches!(missing.status, Status::Number(404)));
        assert_eq!(missing.description.value(), "Item not found");
        assert!(missing.body.is_none());
        assert_eq!(shown(&taken.status), "StatusCode :: CONFLICT");
        assert_eq!(taken.description.value(), "Taken");
        assert_eq!(shown(&taken.body), "Conflict");
        assert!(matches!(arguments.status, Some(Status::Number(200))));
    }

    #[test]
    fn reads_dependencies_in_order_without_counting_them_as_a_response_setting() {
        let arguments = arguments(quote!("/items", dependencies(VerifiedKey, auth::Token,)));

        let dependencies: Vec<_> = arguments.dependencies.iter().map(shown).collect();
        assert_eq!(dependencies, ["VerifiedKey", "auth :: Token"]);
        assert!(arguments.first_response_setting.is_none());
    }

    #[test]
    fn reads_scopes_in_order_without_counting_them_as_a_response_setting() {
        let arguments = arguments(quote!("/users/me/items", scopes("me", "items",)));

        let scopes: Vec<_> = arguments.scopes.iter().map(LitStr::value).collect();
        assert_eq!(scopes, ["me", "items"]);
        assert!(arguments.first_response_setting.is_none());
    }

    #[test]
    fn rejects_a_number_that_is_not_a_status() {
        for tokens in [
            quote!("/", status = 99),
            quote!("/", status = 1000),
            quote!("/", status = 70000),
            quote!("/", responses(42 = "Answer")),
        ] {
            assert_eq!(error(tokens), EXPECTED_STATUS);
        }
    }

    #[test]
    fn rejects_unknown_repeated_and_empty_settings() {
        assert_eq!(error(quote!("/", "/home")), EXPECTED_SETTING);
        assert_eq!(error(quote!("/", status_code = 201)), EXPECTED_SETTING);
        assert_eq!(
            error(quote!("/", status = 201, status = 202)),
            "the status is already set"
        );
        assert_eq!(
            error(quote!("/", responses(404 = "a"), responses(409 = "b"))),
            "the responses are already listed"
        );
        assert_eq!(
            error(quote!("/", responses())),
            "`responses(...)` lists no response"
        );
        assert_eq!(
            error(quote!("/", dependencies(A), dependencies(B))),
            "the dependencies are already listed"
        );
        assert_eq!(
            error(quote!("/", dependencies())),
            "`dependencies(...)` lists no dependency"
        );
        assert_eq!(
            error(quote!("/", scopes("a"), scopes("b"))),
            "the scopes are already listed"
        );
        assert_eq!(error(quote!("/", scopes())), "`scopes(...)` lists no scope");
        assert_eq!(error(quote!("/", scopes(items))), "expected string literal");
    }

    #[test]
    fn rejects_a_response_that_is_not_a_description_and_a_body() {
        assert_eq!(
            error(quote!("/", responses(404 = ("Missing", Message, Extra)))),
            "expected `(\"description\", Body)`"
        );
        assert_eq!(
            error(quote!("/", responses(404 = ("Missing")))),
            "expected `,`"
        );
        assert_eq!(
            error(quote!("/", responses(404 = Message))),
            "expected string literal"
        );
    }
}
