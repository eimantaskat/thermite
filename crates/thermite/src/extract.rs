mod optional;
mod parameters;
mod tuple;

use std::future::Future;

use thermite_core::{Arguments, Request, RouteDescription};

use crate::requirements::Requirements;
use crate::response::{IntoResponse, describe_failures};

pub use optional::OptionalFromRequest;
pub(crate) use parameters::serde_field_names;
pub use parameters::{Cookie, Header, Path, Query};

/// Something a handler takes as an argument, read from the request, like a FastAPI parameter.
///
/// What it reads is declared in [`describe`](Self::describe), so the core validates it before any
/// extractor runs and the docs list it. A tuple of extractors is one too, which a
/// [`Dependency`](crate::Dependency) uses to need several.
pub trait FromRequest: Sized + Send {
    /// What the route answers when extracting fails, such as a 422 or a 401.
    type Rejection: IntoResponse;

    /// Declares what the extractor reads, such as parameters or a body; by default nothing.
    ///
    /// The core validates what is declared here before any extractor runs.
    #[must_use]
    fn describe(description: RouteDescription) -> RouteDescription {
        description
    }

    /// Records what the extractor needs, gathered when the route is added.
    ///
    /// That is the state the app checks for when it starts, and what each request sets up. An
    /// extractor built on others, such as `State`, `Depends` or
    /// [`RequestInfo`](crate::RequestInfo), forwards to theirs: one that makes a `RequestInfo`
    /// in its `from_request` and forwards nothing leaves its route's requests without the route
    /// table, so `url_for` always returns
    /// [`UrlForError::NoRouteTable`](crate::UrlForError::NoRouteTable).
    fn require(_: &mut Requirements) {}

    /// Reads the extractor from the request and the arguments validated from it.
    fn from_request(
        request: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send;
}

// what an extractor rejects with is a response of the route too
pub(crate) fn describe_extractor<Extractor: FromRequest>(
    description: RouteDescription,
) -> RouteDescription {
    describe_failures::<Extractor::Rejection>(Extractor::describe(description))
}
