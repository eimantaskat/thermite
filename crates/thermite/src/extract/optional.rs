use std::future::Future;

use thermite_core::{Arguments, Request, RouteDescription};

use crate::extract::FromRequest;
use crate::requirements::Requirements;
use crate::response::IntoResponse;

/// An extractor a handler can take as `Option`, which is `None` when the request leaves out what it reads.
///
/// Only a value that is absent is `None`: one that is sent but malformed or invalid is refused as
/// it is without `Option`. [`Json`](crate::Json) is `None` for an empty body, like FastAPI's
/// `item: Item | None = None`; a security scheme for a request without credentials, like
/// `auto_error=False`; [`Extension`](crate::Extension) when no middleware put the value there.
/// An `Option` of an extractor without an implementation, such as `Query` or `Depends`, whose
/// values have nothing absent to stand for, doesn't compile.
///
/// ```
/// use serde::Deserialize;
/// use thermite::{Json, Model, post};
///
/// #[derive(Deserialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct Item {
///     name: String,
/// }
///
/// #[post("/items")]
/// async fn create_item(item: Option<Json<Item>>) -> String {
///     match item {
///         Some(Json(item)) => item.name,
///         None => "no item".to_owned(),
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be taken as an `Option`",
    label = "not an optional extractor",
    note = "only `Json`, `Extension` and security schemes can be taken as `Option`",
    note = "a parameter is made optional by its field, as `Option<T>` or with `#[model(default = ...)]`"
)]
pub trait OptionalFromRequest: FromRequest {
    /// What the route answers when what is sent fails, which may differ from the extractor's own.
    type Rejection: IntoResponse;

    /// Declares what the extractor reads, as optional.
    #[must_use]
    fn describe_optional(description: RouteDescription) -> RouteDescription;

    /// Reads the extractor, or `None` when the request leaves out what it reads.
    fn from_request_optional(
        request: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Option<Self>, <Self as OptionalFromRequest>::Rejection>> + Send;
}

impl<T: OptionalFromRequest> FromRequest for Option<T> {
    type Rejection = <T as OptionalFromRequest>::Rejection;

    fn describe(description: RouteDescription) -> RouteDescription {
        T::describe_optional(description)
    }

    fn require(requirements: &mut Requirements) {
        T::require(requirements);
    }

    fn from_request(
        request: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        T::from_request_optional(request, arguments)
    }
}
