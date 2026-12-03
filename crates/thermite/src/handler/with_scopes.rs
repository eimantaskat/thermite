use thermite_core::{Arguments, Request, Response, RouteDescription};

use super::Handler;
use crate::requirements::Requirements;

/// A handler whose route requires OAuth2 scopes, made by [`Handler::scopes`](crate::Handler::scopes).
#[derive(Debug, Clone)]
pub struct WithScopes<Function> {
    handler: Function,
    scopes: Vec<String>,
}

impl<Function> WithScopes<Function> {
    pub(crate) fn new(handler: Function, scopes: Vec<String>) -> Self {
        Self { handler, scopes }
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn handler(&self) -> &Function {
        &self.handler
    }

    pub(crate) fn add_scopes(&self, description: RouteDescription) -> RouteDescription {
        description.with_scopes(self.scopes.iter().cloned())
    }
}

// a function that is not a handler would otherwise be pointed at this impl
#[diagnostic::do_not_recommend]
impl<Function, Extractors> Handler<Extractors> for WithScopes<Function>
where
    Function: Handler<Extractors>,
{
    fn describe(&self, description: RouteDescription) -> RouteDescription {
        self.add_scopes(self.handler.describe(description))
    }

    fn require(requirements: &mut Requirements) {
        Function::require(requirements);
    }

    async fn call(&self, request: Request, arguments: Arguments) -> Response {
        self.handler.call(request, arguments).await
    }
}
