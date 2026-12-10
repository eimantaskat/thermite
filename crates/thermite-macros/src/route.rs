use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{Attribute, Error, ItemFn};

use crate::attributes_named;
use crate::doc_comment::doc_comment;
use crate::route_arguments::{DocsSettings, LimitSettings, RouteArguments};

#[derive(Debug, Clone, Copy)]
pub(crate) enum RouteKind<'method> {
    Method(&'method str),
    WebSocket,
}

pub(crate) fn expand(
    kind: RouteKind<'_>,
    arguments: TokenStream,
    function: TokenStream,
) -> syn::Result<TokenStream> {
    let arguments: RouteArguments = syn::parse2(arguments)?;
    let path = &arguments.path;
    let function: ItemFn = syn::parse2(function)?;
    let signature = &function.sig;
    if let Some(receiver) = signature.receiver() {
        return Err(Error::new_spanned(
            receiver,
            "a route handler is a free function, not a method",
        ));
    }
    if !signature.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &signature.generics,
            "a route handler cannot be generic",
        ));
    }
    let name = &signature.ident;
    let visibility = &function.vis;
    let route = match kind {
        RouteKind::Method(method) => {
            let method = Ident::new(method, Span::call_site());
            let handler = handler(&arguments, name);
            let docs = docs_settings(&arguments.docs, &function.attrs);
            if let Some((setting, _)) = &arguments.limits.websocket {
                return Err(Error::new(
                    setting.span(),
                    "only a WebSocket route takes WebSocket limits",
                ));
            }
            if let Some((setting, _)) = &arguments.limits.websocket_origins {
                return Err(Error::new(
                    setting.span(),
                    "only a WebSocket route takes WebSocket origins",
                ));
            }
            let limits = limit_settings(&arguments.limits);
            let named = named(&arguments);
            quote! { ::thermite::Route::new(::thermite::Method::#method, #path, #handler) #named #limits #docs }
        }
        RouteKind::WebSocket => {
            if let Some(setting) = arguments.first_response_setting {
                return Err(Error::new(
                    setting,
                    "a WebSocket route takes only its path, name, dependencies, scopes and limits, since it answers no status",
                ));
            }
            if let Some(setting) = arguments.docs.first {
                return Err(Error::new(
                    setting,
                    "a WebSocket route takes only its path, name, dependencies, scopes and limits, since it is not in the docs",
                ));
            }
            if let Some((setting, _)) = &arguments.limits.body {
                return Err(Error::new(
                    setting.span(),
                    "a WebSocket route takes no body limit, since a handshake has no body",
                ));
            }
            if let Some((setting, _)) = &arguments.limits.body_read_timeout {
                return Err(Error::new(
                    setting.span(),
                    "a WebSocket route takes no body read timeout, since a handshake has no body",
                ));
            }
            let handler = guarded(&quote!(::thermite::WebSocketHandler), &arguments, name);
            let limits = limit_settings(&arguments.limits);
            let named = named(&arguments);
            quote! { ::thermite::Route::websocket(#path, #handler) #named #limits }
        }
    };
    let conditions: Vec<_> = attributes_named(&function.attrs, "cfg").collect();
    // a braced struct lives only in the type namespace, so it can share the function's name
    Ok(quote! {
        #function

        #(#conditions)*
        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        #visibility struct #name {}

        #(#conditions)*
        // a deprecated handler can still be served, and its route is no use of its own
        #[allow(deprecated)]
        impl #name {
            #visibility fn route() -> ::thermite::Route {
                #route
            }
        }
    })
}

// the status goes on first, so a 200 listed by `responses` is not moved to it
fn handler(arguments: &RouteArguments, name: &Ident) -> TokenStream {
    let mut handler = guarded(&quote!(::thermite::Handler), arguments, name);
    if let Some(status) = &arguments.status {
        handler = quote!(::thermite::Handler::status(#handler, #status));
    }
    for response in &arguments.responses {
        let status = &response.status;
        let description = &response.description;
        handler = if let Some(body) = &response.body {
            quote!(::thermite::Handler::response_with_body::<#body>(#handler, #status, #description))
        } else {
            quote!(::thermite::Handler::response(#handler, #status, #description))
        };
    }
    handler
}

fn named(arguments: &RouteArguments) -> TokenStream {
    arguments
        .name
        .as_ref()
        .map(|name| quote!(.name(#name)))
        .unwrap_or_default()
}

fn limit_settings(settings: &LimitSettings) -> TokenStream {
    let mut calls = TokenStream::new();
    if let Some((_, bytes)) = &settings.body {
        calls.extend(quote!(.body_limit(#bytes)));
    }
    if let Some((_, timeout)) = &settings.body_read_timeout {
        calls.extend(quote!(.body_read_timeout(#timeout)));
    }
    if let Some((_, limits)) = &settings.input {
        calls.extend(quote!(.input_limits(#limits)));
    }
    if let Some((_, limits)) = &settings.websocket {
        calls.extend(quote!(.websocket_limits(#limits)));
    }
    if let Some((_, origins)) = &settings.websocket_origins {
        calls.extend(quote!(.websocket_origins(#origins)));
    }
    calls
}

// the doc comment stands in for a description, as FastAPI reads the docstring
fn docs_settings(settings: &DocsSettings, attributes: &[Attribute]) -> TokenStream {
    let mut calls = TokenStream::new();
    for tag in &settings.tags {
        calls.extend(quote!(.tag(#tag)));
    }
    if let Some(summary) = &settings.summary {
        calls.extend(quote!(.summary(#summary)));
    }
    match (&settings.description, doc_comment(attributes)) {
        (Some(description), _) => calls.extend(quote!(.description(#description))),
        (None, Some(doc_comment)) => calls.extend(quote!(.description(#doc_comment))),
        (None, None) => {}
    }
    if let Some(description) = &settings.response_description {
        calls.extend(quote!(.response_description(#description)));
    }
    if let Some(operation_id) = &settings.operation_id {
        calls.extend(quote!(.operation_id(#operation_id)));
    }
    if attributes_named(attributes, "deprecated").next().is_some() {
        calls.extend(quote!(.deprecated()));
    }
    if settings
        .include_in_schema
        .as_ref()
        .is_some_and(|included| !included.value)
    {
        calls.extend(quote!(.excluded_from_schema()));
    }
    calls
}

// the handler with the dependencies and scopes of its route
fn guarded(handler_trait: &TokenStream, arguments: &RouteArguments, name: &Ident) -> TokenStream {
    let handler = arguments.dependencies.iter().fold(
        quote!(#name),
        |handler, dependency| quote!(#handler_trait::dependency::<#dependency>(#handler)),
    );
    if arguments.scopes.is_empty() {
        return handler;
    }
    let scopes = &arguments.scopes;
    quote!(#handler_trait::scopes(#handler, [#(#scopes),*]))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn expanded(path: TokenStream, function: TokenStream) -> String {
        expand(RouteKind::Method("GET"), path, function)
            .unwrap()
            .to_string()
    }

    fn error(path: TokenStream, function: TokenStream) -> String {
        expand(RouteKind::Method("GET"), path, function)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_websocket_route_is_added_with_its_own_constructor() {
        let function = quote! {
            async fn chat(socket: WebSocket) {}
        };

        let expected = quote! {
            async fn chat(socket: WebSocket) {}

            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            struct chat {}

            #[allow(deprecated)]
            impl chat {
                fn route() -> ::thermite::Route {
                    ::thermite::Route::websocket("/chat", chat)
                }
            }
        };
        let expanded = expand(RouteKind::WebSocket, quote!("/chat"), function).unwrap();

        assert_eq!(expanded.to_string(), expected.to_string());
    }

    #[test]
    fn keeps_the_function_and_adds_its_route_under_the_same_name() {
        let function = quote! {
            pub(crate) async fn read_item(Path(path): Path<ItemPath>) -> String {
                path.item_id.to_string()
            }
        };

        let expected = quote! {
            pub(crate) async fn read_item(Path(path): Path<ItemPath>) -> String {
                path.item_id.to_string()
            }

            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub(crate) struct read_item {}

            #[allow(deprecated)]
            impl read_item {
                pub(crate) fn route() -> ::thermite::Route {
                    ::thermite::Route::new(::thermite::Method::GET, "/items/{item_id}", read_item)
                }
            }
        };
        assert_eq!(
            expanded(quote!("/items/{item_id}"), function),
            expected.to_string()
        );
    }

    #[test]
    fn wraps_the_handler_in_its_status_then_its_responses_in_order() {
        let function = quote! {
            async fn create_item() {}
        };
        let arguments = quote! {
            "/items",
            status = StatusCode::CREATED,
            responses(404 = "Missing", 409 = ("Taken", Conflict))
        };

        let (missing, taken) = (status_tokens(404), status_tokens(409));
        let expected = quote! {
            ::thermite::Route::new(
                ::thermite::Method::GET,
                "/items",
                ::thermite::Handler::response_with_body::<Conflict>(
                    ::thermite::Handler::response(
                        ::thermite::Handler::status(create_item, StatusCode::CREATED),
                        #missing,
                        "Missing"
                    ),
                    #taken,
                    "Taken"
                )
            )
        };
        assert!(expanded(arguments, function).contains(&expected.to_string()));
    }

    fn status_tokens(number: u16) -> TokenStream {
        quote! {
            const {
                match ::thermite::StatusCode::from_u16(#number) {
                    ::core::result::Result::Ok(status) => status,
                    ::core::result::Result::Err(_) => ::thermite::StatusCode::OK,
                }
            }
        }
    }

    #[test]
    fn adds_the_dependencies_in_order_inside_the_status() {
        let function = quote! {
            async fn read_reports() {}
        };
        let arguments = quote!(
            "/reports",
            status = StatusCode::ACCEPTED,
            dependencies(Key, Token)
        );

        let expected = quote! {
            ::thermite::Handler::status(
                ::thermite::Handler::dependency::<Token>(
                    ::thermite::Handler::dependency::<Key>(read_reports)
                ),
                StatusCode::ACCEPTED
            )
        };
        assert!(expanded(arguments, function).contains(&expected.to_string()));
    }

    #[test]
    fn adds_the_scopes_after_the_dependencies() {
        let function = quote! {
            async fn read_own_items() {}
        };
        let arguments = quote!("/users/me/items", scopes("me", "items"), dependencies(Key));

        let expected = quote! {
            ::thermite::Handler::scopes(
                ::thermite::Handler::dependency::<Key>(read_own_items),
                ["me", "items"]
            )
        };
        assert!(expanded(arguments, function).contains(&expected.to_string()));
    }

    #[test]
    fn a_websocket_route_takes_scopes() {
        let function = quote! {
            async fn chat(socket: WebSocket) {}
        };

        let expanded = expand(
            RouteKind::WebSocket,
            quote!("/chat", scopes("chat")),
            function,
        )
        .unwrap()
        .to_string();

        let expected = quote! {
            ::thermite::Route::websocket("/chat", ::thermite::WebSocketHandler::scopes(chat, ["chat"]))
        };
        assert!(expanded.contains(&expected.to_string()));
    }

    #[test]
    fn a_websocket_route_takes_dependencies() {
        let function = quote! {
            async fn chat(socket: WebSocket) {}
        };

        let expanded = expand(
            RouteKind::WebSocket,
            quote!("/chat", dependencies(Key)),
            function,
        )
        .unwrap()
        .to_string();

        let expected = quote! {
            ::thermite::Route::websocket("/chat", ::thermite::WebSocketHandler::dependency::<Key>(chat))
        };
        assert!(expanded.contains(&expected.to_string()));
    }

    #[test]
    fn rejects_a_status_or_responses_on_a_websocket_route() {
        for arguments in [
            quote!("/chat", status = 101),
            quote!("/chat", responses(403 = "Refused")),
        ] {
            let error = expand(
                RouteKind::WebSocket,
                arguments,
                quote!(
                    async fn chat() {}
                ),
            )
            .unwrap_err()
            .to_string();

            assert_eq!(
                error,
                "a WebSocket route takes only its path, name, dependencies, scopes and limits, since it answers no status"
            );
        }
    }

    #[test]
    fn describes_the_route_with_its_doc_comment_unindented() {
        let function = quote! {
            /// Create an item.
            ///
            /// With all the information:
            ///
            ///     - name
            #[doc = ""]
            async fn create_item() {}
        };

        let expanded = expanded(quote!("/items"), function);

        let expected = quote! {
            .description("Create an item.\n\nWith all the information:\n\n    - name")
        };
        assert!(expanded.contains(&expected.to_string()), "{expanded}");
    }

    #[test]
    fn reads_only_the_doc_attributes_that_hold_text() {
        let function = quote! {
            #[doc(alias = "make")]
            #[doc = include_str!("item.md")]
            /// Create an item.
            async fn create_item() {}
        };

        let expanded = expanded(quote!("/items"), function);

        assert!(
            expanded.contains(r#". description ("Create an item.")"#),
            "{expanded}"
        );
    }

    #[test]
    fn an_explicit_description_replaces_the_doc_comment() {
        let function = quote! {
            /// Kept for rustdoc only
            async fn create_item() {}
        };

        let expanded = expanded(quote!("/items", description = "Shown"), function);

        assert!(
            expanded.contains(r#". description ("Shown")"#),
            "{expanded}"
        );
        assert!(!expanded.contains(r#"description ("Kept"#));
    }

    #[test]
    fn a_function_without_a_doc_comment_gets_no_description() {
        let function = quote! {
            #[doc = "   "]
            async fn create_item() {}
        };

        assert!(!expanded(quote!("/items"), function).contains("description"));
    }

    #[test]
    fn names_the_route_before_its_other_settings() {
        let function = quote! {
            async fn read_items() {}
        };

        let http = expanded(
            quote!("/items", name = "items", summary = "Read"),
            function.clone(),
        );
        let websocket = expand(
            RouteKind::WebSocket,
            quote!("/feed", name = "feed"),
            function,
        )
        .unwrap()
        .to_string();

        let expected = quote! {
            ::thermite::Route::new(::thermite::Method::GET, "/items", read_items)
                .name("items")
                .summary("Read")
        };
        assert!(http.contains(&expected.to_string()), "{http}");
        let expected = quote!(::thermite::Route::websocket("/feed", read_items).name("feed"));
        assert!(websocket.contains(&expected.to_string()), "{websocket}");
    }

    #[test]
    fn adds_the_docs_settings_after_the_handler() {
        let function = quote! {
            #[deprecated]
            async fn read_items() {}
        };
        let arguments = quote! {
            "/items",
            tags("items", "shop"),
            summary = "Read",
            response_description = "The items",
            operation_id = "readItems",
            include_in_schema = false
        };

        let expected = quote! {
            ::thermite::Route::new(::thermite::Method::GET, "/items", read_items)
                .tag("items")
                .tag("shop")
                .summary("Read")
                .response_description("The items")
                .operation_id("readItems")
                .deprecated()
                .excluded_from_schema()
        };
        assert!(expanded(arguments, function).contains(&expected.to_string()));
    }

    #[test]
    fn adds_the_limits_after_the_handler() {
        let function = quote!(
            async fn upload() {}
        );
        let arguments = quote!(
            "/upload",
            summary = "Upload",
            input_limits = InputLimits::default(),
            body_read_timeout = Duration::from_secs(600),
            body_limit = 4 * MIB
        );

        let expected = quote! {
            ::thermite::Route::new(::thermite::Method::POST, "/upload", upload)
                .body_limit(4 * MIB)
                .body_read_timeout(Duration::from_secs(600))
                .input_limits(InputLimits::default())
                .summary("Upload")
        };
        let expanded = expand(RouteKind::Method("POST"), arguments, function)
            .unwrap()
            .to_string();
        assert!(expanded.contains(&expected.to_string()), "{expanded}");
    }

    #[test]
    fn a_websocket_route_takes_input_limits_but_no_body_limit() {
        let function = quote!(
            async fn chat(socket: WebSocket) {}
        );

        let expanded = expand(
            RouteKind::WebSocket,
            quote!("/chat", input_limits = InputLimits::default()),
            function.clone(),
        )
        .unwrap()
        .to_string();
        let error = expand(
            RouteKind::WebSocket,
            quote!("/chat", body_limit = 1),
            function,
        )
        .unwrap_err()
        .to_string();

        assert!(
            expanded.contains(". input_limits (InputLimits :: default ())"),
            "{expanded}"
        );
        assert_eq!(
            error,
            "a WebSocket route takes no body limit, since a handshake has no body"
        );
        let error = expand(
            RouteKind::WebSocket,
            quote!("/chat", body_read_timeout = None),
            quote!(
                async fn chat(socket: WebSocket) {}
            ),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "a WebSocket route takes no body read timeout, since a handshake has no body"
        );
    }

    #[test]
    fn only_a_websocket_route_takes_websocket_origins() {
        let expanded = expand(
            RouteKind::WebSocket,
            quote!("/chat", websocket_origins = WebSocketOrigins::any()),
            quote!(
                async fn chat(socket: WebSocket) {}
            ),
        )
        .unwrap()
        .to_string();
        let error = expand(
            RouteKind::Method("GET"),
            quote!("/items", websocket_origins = WebSocketOrigins::any()),
            quote!(
                async fn read_items() {}
            ),
        )
        .unwrap_err()
        .to_string();

        assert!(
            expanded.contains(". websocket_origins (WebSocketOrigins :: any ())"),
            "{expanded}"
        );
        assert_eq!(error, "only a WebSocket route takes WebSocket origins");
    }

    #[test]
    fn only_a_websocket_route_takes_websocket_limits() {
        let expanded = expand(
            RouteKind::WebSocket,
            quote!("/chat", websocket_limits = WebSocketLimits::default()),
            quote!(
                async fn chat(socket: WebSocket) {}
            ),
        )
        .unwrap()
        .to_string();
        let error = expand(
            RouteKind::Method("GET"),
            quote!("/items", websocket_limits = WebSocketLimits::default()),
            quote!(
                async fn read_items() {}
            ),
        )
        .unwrap_err()
        .to_string();

        assert!(
            expanded.contains(". websocket_limits (WebSocketLimits :: default ())"),
            "{expanded}"
        );
        assert_eq!(error, "only a WebSocket route takes WebSocket limits");
    }

    #[test]
    fn a_route_included_in_the_schema_is_not_excluded() {
        let function = quote!(
            async fn read_items() {}
        );

        let expanded = expanded(quote!("/items", include_in_schema = true), function);

        assert!(!expanded.contains("excluded_from_schema"));
    }

    #[test]
    fn rejects_docs_settings_on_a_websocket_route_and_ignores_its_doc_comment() {
        let function = quote! {
            /// Chat with everyone
            #[deprecated]
            async fn chat(socket: WebSocket) {}
        };

        let error = expand(
            RouteKind::WebSocket,
            quote!("/chat", summary = "Chat"),
            function.clone(),
        )
        .unwrap_err()
        .to_string();
        let expanded = expand(RouteKind::WebSocket, quote!("/chat"), function)
            .unwrap()
            .to_string();

        assert_eq!(
            error,
            "a WebSocket route takes only its path, name, dependencies, scopes and limits, since it is not in the docs"
        );
        assert!(!expanded.contains(". description"));
        assert!(!expanded.contains(". deprecated"));
    }

    #[test]
    fn leaves_out_the_route_wherever_the_function_is_left_out() {
        let function = quote! {
            #[cfg(feature = "admin")]
            #[inline]
            async fn admin() {}
        };

        let expanded = expanded(quote!("/admin"), function);

        assert_eq!(expanded.matches("# [cfg (feature = \"admin\")]").count(), 3);
        assert_eq!(expanded.matches("# [inline]").count(), 1);
    }

    #[test]
    fn rejects_a_path_that_is_not_a_single_string() {
        let function = quote!(
            async fn home() {}
        );

        assert_eq!(
            error(quote!(), function.clone()),
            "unexpected end of input, expected string literal"
        );
        assert_eq!(
            error(quote!(home), function.clone()),
            "expected string literal"
        );
        assert_eq!(
            error(quote!("/", "/home"), function),
            crate::route_arguments::EXPECTED_SETTING
        );
    }

    #[test]
    fn rejects_anything_but_a_free_function_that_is_not_generic() {
        let method = quote!(
            async fn read(&self) {}
        );
        let generic = quote!(
            async fn read<T>() {}
        );
        let structure = quote!(
            struct Item;
        );

        assert_eq!(
            error(quote!("/"), method),
            "a route handler is a free function, not a method"
        );
        assert_eq!(
            error(quote!("/"), generic),
            "a route handler cannot be generic"
        );
        assert_eq!(error(quote!("/"), structure), "expected `fn`");
    }
}
