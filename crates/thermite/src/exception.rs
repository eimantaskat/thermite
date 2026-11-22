use std::error::Error as StdError;
use std::fmt;

use thermite_core::{Response, response_error};

use crate::request_info::RequestInfo;
use crate::response::IntoResponse;

type ExceptionHandler = Box<
    dyn Fn(&RequestInfo, &(dyn StdError + Send + Sync + 'static)) -> Option<Response> + Send + Sync,
>;

#[derive(Default)]
pub(crate) struct ExceptionHandlers(Vec<ExceptionHandler>);

impl ExceptionHandlers {
    pub(crate) fn add<E, Output>(
        &mut self,
        handler: impl Fn(&RequestInfo, &E) -> Output + Send + Sync + 'static,
    ) where
        E: StdError + Send + Sync + 'static,
        Output: IntoResponse,
    {
        self.0.push(Box::new(move |request, error| {
            error
                .downcast_ref::<E>()
                .map(|error| handler(request, error).into_response())
        }));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    // searched newest first, so a later handler for the same type replaces an earlier one, as in FastAPI
    pub(crate) fn handle(&self, request: Option<&RequestInfo>, response: Response) -> Response {
        let Some(error) = response_error(&response) else {
            return response;
        };
        if let Some(handled) = request.and_then(|request| {
            self.0
                .iter()
                .rev()
                .find_map(|handler| handler(request, error))
        }) {
            return handled;
        }
        if response.status().is_server_error() {
            tracing::error!(%error, "an error reached the client unhandled");
        }
        response
    }
}

impl fmt::Debug for ExceptionHandlers {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExceptionHandlers")
            .field("len", &self.0.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use thermite_core::HttpError;

    use super::*;

    #[test]
    fn debug_output_counts_the_handlers() {
        let mut handlers = ExceptionHandlers::default();
        handlers.add(|_: &RequestInfo, error: &HttpError| error.status());

        assert_eq!(format!("{handlers:?}"), "ExceptionHandlers { len: 1 }");
    }
}
