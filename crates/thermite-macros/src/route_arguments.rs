use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
    Error, Expr, ExprLit, Ident, Lit, LitBool, LitInt, LitStr, Path, Token, Type, parenthesized,
    token,
};

pub(crate) const EXPECTED_SETTING: &str = "expected `name`, `status`, `responses`, `dependencies`, `scopes`, `body_limit`, `body_read_timeout`, `input_limits`, `websocket_limits`, `websocket_origins`, `tags`, `summary`, `description`, `response_description`, `operation_id` or `include_in_schema`";
const EXPECTED_STATUS: &str = "a status is a number from 100 to 999";

// what a route attribute takes: `"/items", status = 201, responses(404 = "Item not found"), dependencies(Key), scopes("items"), summary = "..."`
pub(crate) struct RouteArguments {
    pub(crate) path: LitStr,
    pub(crate) name: Option<LitStr>,
    pub(crate) status: Option<Status>,
    pub(crate) responses: Vec<ListedResponse>,
    pub(crate) dependencies: Vec<Type>,
    pub(crate) scopes: Vec<LitStr>,
    pub(crate) limits: LimitSettings,
    pub(crate) docs: DocsSettings,
    // where the first status or response is, for an error on a route that answers none
    pub(crate) first_response_setting: Option<Span>,
}

// what the docs show of the route beside its inputs and responses
#[derive(Default)]
pub(crate) struct DocsSettings {
    pub(crate) tags: Vec<LitStr>,
    pub(crate) summary: Option<LitStr>,
    pub(crate) description: Option<LitStr>,
    pub(crate) response_description: Option<LitStr>,
    pub(crate) operation_id: Option<LitStr>,
    pub(crate) include_in_schema: Option<LitBool>,
    // where the first is, for an error on a route the docs leave out
    pub(crate) first: Option<Span>,
}

// expressions, so a limit can be written as `10 * 1024 * 1024` or a constant, each with its setting's name for errors
#[derive(Default)]
pub(crate) struct LimitSettings {
    pub(crate) body: Option<(Ident, Expr)>,
    pub(crate) body_read_timeout: Option<(Ident, Expr)>,
    pub(crate) input: Option<(Ident, Expr)>,
    pub(crate) websocket: Option<(Ident, Expr)>,
    // not a limit, but set and refused on an HTTP route the same way
    pub(crate) websocket_origins: Option<(Ident, Expr)>,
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
            name: None,
            status: None,
            responses: Vec::new(),
            dependencies: Vec::new(),
            scopes: Vec::new(),
            limits: LimitSettings::default(),
            docs: DocsSettings::default(),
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
            if name == "name" {
                if arguments.name.is_some() {
                    return Err(Error::new(name.span(), "the name is already set"));
                }
                input.parse::<Token![=]>()?;
                let given: LitStr = input.parse()?;
                if given.value().is_empty() {
                    return Err(Error::new(given.span(), "a route's name can't be empty"));
                }
                arguments.name = Some(given);
                continue;
            }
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
            if arguments.limits.parse_setting(&name, input)? {
                continue;
            }
            if arguments.docs.parse_setting(&name, input)? {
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

impl LimitSettings {
    // false when `name` is not a limit setting
    fn parse_setting(&mut self, name: &Ident, input: ParseStream<'_>) -> syn::Result<bool> {
        let setting = match name.to_string().as_str() {
            "body_limit" => &mut self.body,
            "body_read_timeout" => &mut self.body_read_timeout,
            "input_limits" => &mut self.input,
            "websocket_limits" => &mut self.websocket,
            "websocket_origins" => &mut self.websocket_origins,
            _ => return Ok(false),
        };
        if setting.is_some() {
            return Err(Error::new(name.span(), format!("`{name}` is already set")));
        }
        input.parse::<Token![=]>()?;
        *setting = Some((name.clone(), input.parse()?));
        Ok(true)
    }
}

impl DocsSettings {
    // false when `name` is not a docs setting
    fn parse_setting(&mut self, name: &Ident, input: ParseStream<'_>) -> syn::Result<bool> {
        let text = match name.to_string().as_str() {
            "summary" => &mut self.summary,
            "description" => &mut self.description,
            "response_description" => &mut self.response_description,
            "operation_id" => &mut self.operation_id,
            "tags" => {
                if !self.tags.is_empty() {
                    return Err(Error::new(name.span(), "the tags are already listed"));
                }
                let content;
                parenthesized!(content in input);
                let tags = Punctuated::<LitStr, Token![,]>::parse_terminated(&content)?;
                if tags.is_empty() {
                    return Err(Error::new(name.span(), "`tags(...)` lists no tag"));
                }
                self.tags = tags.into_iter().collect();
                self.first.get_or_insert(name.span());
                return Ok(true);
            }
            "include_in_schema" => {
                if self.include_in_schema.is_some() {
                    return Err(Error::new(
                        name.span(),
                        "`include_in_schema` is already set",
                    ));
                }
                input.parse::<Token![=]>()?;
                self.include_in_schema = Some(input.parse()?);
                self.first.get_or_insert(name.span());
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if text.is_some() {
            return Err(Error::new(name.span(), format!("`{name}` is already set")));
        }
        input.parse::<Token![=]>()?;
        *text = Some(input.parse()?);
        self.first.get_or_insert(name.span());
        Ok(true)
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
            assert_eq!(arguments.docs.tags.len(), 0);
            assert!(arguments.docs.first.is_none());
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
    fn reads_the_docs_settings_without_counting_them_as_a_response_setting() {
        let arguments = arguments(quote!(
            "/items",
            tags("items", "shop"),
            summary = "Read the items",
            description = "All of them",
            response_description = "The items",
            operation_id = "readItems",
            include_in_schema = false,
        ));

        let docs = &arguments.docs;
        let tags: Vec<_> = docs.tags.iter().map(LitStr::value).collect();
        assert_eq!(tags, ["items", "shop"]);
        assert_eq!(docs.summary.as_ref().unwrap().value(), "Read the items");
        assert_eq!(docs.description.as_ref().unwrap().value(), "All of them");
        assert_eq!(
            docs.response_description.as_ref().unwrap().value(),
            "The items"
        );
        assert_eq!(docs.operation_id.as_ref().unwrap().value(), "readItems");
        assert!(!docs.include_in_schema.as_ref().unwrap().value);
        assert!(docs.first.is_some());
        assert!(arguments.first_response_setting.is_none());
    }

    #[test]
    fn reads_the_name_without_counting_it_as_a_docs_or_response_setting() {
        let arguments = arguments(quote!("/", name = "home"));

        assert_eq!(arguments.name.as_ref().unwrap().value(), "home");
        assert!(arguments.docs.first.is_none());
        assert!(arguments.first_response_setting.is_none());
        assert_eq!(
            error(quote!("/", name = "a", name = "b")),
            "the name is already set"
        );
        assert_eq!(
            error(quote!("/", name = "")),
            "a route's name can't be empty"
        );
    }

    #[test]
    fn rejects_a_docs_setting_given_twice_or_empty() {
        assert_eq!(
            error(quote!("/", summary = "a", summary = "b")),
            "`summary` is already set"
        );
        assert_eq!(
            error(quote!("/", operation_id = "a", operation_id = "b")),
            "`operation_id` is already set"
        );
        assert_eq!(
            error(quote!(
                "/",
                include_in_schema = false,
                include_in_schema = true
            )),
            "`include_in_schema` is already set"
        );
        assert_eq!(
            error(quote!("/", tags("a"), tags("b"))),
            "the tags are already listed"
        );
        assert_eq!(error(quote!("/", tags())), "`tags(...)` lists no tag");
        assert_eq!(error(quote!("/", summary = 5)), "expected string literal");
        assert_eq!(
            error(quote!("/", include_in_schema = "no")),
            "expected boolean literal"
        );
    }

    #[test]
    fn reads_the_limits_as_expressions_without_counting_them_as_a_response_setting() {
        let read = arguments(quote!(
            "/",
            body_limit = 4 * MIB,
            input_limits = InputLimits::default().with_file_limit(1)
        ));

        assert_eq!(shown(read.limits.body.unwrap().1), shown(quote!(4 * MIB)));
        assert_eq!(
            shown(read.limits.input.unwrap().1),
            shown(quote!(InputLimits::default().with_file_limit(1)))
        );
        assert!(read.first_response_setting.is_none());
        assert!(read.docs.first.is_none());
    }

    #[test]
    fn rejects_a_limit_given_twice_or_without_a_value() {
        assert_eq!(
            error(quote!("/", body_limit = 1, body_limit = 2)),
            "`body_limit` is already set"
        );
        assert_eq!(
            error(quote!("/", input_limits = a, input_limits = b)),
            "`input_limits` is already set"
        );
        assert_eq!(error(quote!("/", body_limit)), "expected `=`");
        assert_eq!(
            error(quote!("/", input_limits =)),
            "unexpected end of input, expected an expression"
        );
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
