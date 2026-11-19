use http::StatusCode;
use thermite_core::{Arguments, Request, Response, RouteDescription};

use super::Handler;
use crate::requirements::Requirements;
use crate::response::DefaultStatus;

/// A handler whose returned data answers with another status, made by [`Handler::status`](crate::Handler::status).
#[derive(Debug, Clone)]
pub struct WithStatus<Function> {
    handler: Function,
    status: StatusCode,
}

impl<Function> WithStatus<Function> {
    pub(super) fn new(handler: Function, status: StatusCode) -> Self {
        Self { handler, status }
    }
}

// a function that is not a handler would otherwise be pointed at this impl
#[diagnostic::do_not_recommend]
impl<Function, Extractors> Handler<Extractors> for WithStatus<Function>
where
    Function: Handler<Extractors>,
{
    fn describe(&self, description: RouteDescription) -> RouteDescription {
        self.handler.describe(description).with_status(self.status)
    }

    fn require(requirements: &mut Requirements) {
        Function::require(requirements);
    }

    async fn call(&self, request: Request, arguments: Arguments) -> Response {
        let mut response = self.handler.call(request, arguments).await;
        if response
            .extensions_mut()
            .remove::<DefaultStatus>()
            .is_some()
        {
            *response.status_mut() = self.status;
        }
        response
    }
}
