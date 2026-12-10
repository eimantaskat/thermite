use std::error::Error as StdError;
use std::fmt;
use std::future::{Future, ready};
use std::marker::PhantomData;
use std::pin::Pin;

use thermite_core::{FileError, Response, response_error};

use crate::request_info::RequestInfo;
use crate::response::{IntoResponse, send_file};

type Answering<'handler> = Pin<Box<dyn Future<Output = Response> + Send + 'handler>>;

/// A function that answers an error of type `E`, given to [`App::exception_handler`](crate::App::exception_handler).
///
/// It is implemented for functions and closures taking `&RequestInfo` and `&E`, both plain ones
/// returning a response and `async` ones, such as an `async fn` or an `async` closure, whose
/// future can borrow the request and the error. `Kind` tells the two apart, so the compiler
/// can pick one without being told; it is never written by hand.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an exception handler",
    label = "not an exception handler",
    note = "an exception handler takes `&RequestInfo` and a reference to the error, such as `&HttpError`, both written out in a closure, and returns a response, or a future of one that is `Send`"
)]
pub trait ExceptionHandler<E, Kind>: Send + Sync + 'static {
    /// What the handler answers, which for a handler of [`RequestValidationError`](crate::RequestValidationError) the docs show in place of the 422.
    type Output: IntoResponse;

    /// Answers `error`, raised by `request`.
    fn handle<'handler>(
        &'handler self,
        request: &'handler RequestInfo,
        error: &'handler E,
    ) -> impl Future<Output = Response> + Send + 'handler;
}

// the `Kind` of each implementation, public only so the implementations may name them
pub mod kind {
    /// Marks a handler returning its response.
    #[derive(Debug)]
    pub struct Plain;

    /// Marks a handler returning a future of its response.
    #[derive(Debug)]
    pub struct Async;
}

impl<E, Function, Output> ExceptionHandler<E, (kind::Plain, Output)> for Function
where
    E: Sync,
    Function: Fn(&RequestInfo, &E) -> Output + Send + Sync + 'static,
    Output: IntoResponse,
{
    type Output = Output;

    fn handle<'handler>(
        &'handler self,
        request: &'handler RequestInfo,
        error: &'handler E,
    ) -> impl Future<Output = Response> + Send + 'handler {
        ready(self(request, error).into_response())
    }
}

/// A function returning a future that may borrow its arguments, whose type therefore depends on their lifetimes and is named here.
pub trait AsyncExceptionFn<'handler, E: 'handler>:
    Fn(&'handler RequestInfo, &'handler E) -> Self::Answer
{
    /// The future the function returns.
    type Answer: Future<Output = Self::Answered> + Send + 'handler;
    /// What the future answers.
    type Answered: IntoResponse;
}

impl<'handler, E, Function, Answer> AsyncExceptionFn<'handler, E> for Function
where
    E: 'handler,
    Function: Fn(&'handler RequestInfo, &'handler E) -> Answer,
    Answer: Future<Output: IntoResponse> + Send + 'handler,
{
    type Answer = Answer;
    type Answered = Answer::Output;
}

impl<E, Function, Output> ExceptionHandler<E, (kind::Async, Output)> for Function
where
    E: Sync,
    Function:
        for<'handler> AsyncExceptionFn<'handler, E, Answered = Output> + Send + Sync + 'static,
    Output: IntoResponse,
{
    type Output = Output;

    // an async fn's future would capture `Output`, which would then have to outlive `'handler`
    #[allow(clippy::manual_async_fn)]
    fn handle<'handler>(
        &'handler self,
        request: &'handler RequestInfo,
        error: &'handler E,
    ) -> impl Future<Output = Response> + Send + 'handler {
        async move { self(request, error).await.into_response() }
    }
}

// a handler with its error type forgotten, found by downcasting the error a response carries
trait AnyExceptionHandler: Send + Sync {
    fn handle<'handler>(
        &'handler self,
        request: &'handler RequestInfo,
        error: &'handler (dyn StdError + Send + Sync + 'static),
    ) -> Option<Answering<'handler>>;
}

struct Typed<Handler, E, Kind> {
    handler: Handler,
    // a function pointer, so the handler stays Send and Sync whatever `E` and `Kind` are
    types: PhantomData<fn(&E, Kind)>,
}

impl<Handler, E, Kind> AnyExceptionHandler for Typed<Handler, E, Kind>
where
    Handler: ExceptionHandler<E, Kind>,
    E: StdError + Send + Sync + 'static,
{
    fn handle<'handler>(
        &'handler self,
        request: &'handler RequestInfo,
        error: &'handler (dyn StdError + Send + Sync + 'static),
    ) -> Option<Answering<'handler>> {
        let error = error.downcast_ref::<E>()?;
        Some(Box::pin(self.handler.handle(request, error)))
    }
}

#[derive(Default)]
pub(crate) struct ExceptionHandlers(Vec<Box<dyn AnyExceptionHandler>>);

impl ExceptionHandlers {
    pub(crate) fn add<E, Kind>(&mut self, handler: impl ExceptionHandler<E, Kind>)
    where
        E: StdError + Send + Sync + 'static,
        Kind: 'static,
    {
        self.0.push(Box::new(Typed {
            handler,
            types: PhantomData,
        }));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    // searched newest first, so a later handler for the same type replaces an earlier one, as in FastAPI
    pub(crate) async fn handle(
        &self,
        request: Option<&RequestInfo>,
        response: Response,
    ) -> Response {
        let Some(error) = response_error(&response) else {
            return response;
        };
        if let Some(request) = request
            && let Some(answering) = self
                .0
                .iter()
                .rev()
                .find_map(|handler| handler.handle(request, error))
        {
            let response = send_file(request.as_request(), answering.await).await;
            // handed to no exception handler again, so one failing on its own file can't loop
            if let Some(error) = response_error(&response).filter(|error| error.is::<FileError>()) {
                tracing::error!(%error, "an exception handler's file was not sent");
            }
            return response;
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
        handlers.add(async |_: &RequestInfo, error: &HttpError| error.status());

        assert_eq!(format!("{handlers:?}"), "ExceptionHandlers { len: 2 }");
    }
}
