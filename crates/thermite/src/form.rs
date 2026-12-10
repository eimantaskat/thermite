use std::future::{Future, ready};

use serde::de::DeserializeOwned;
use thermite_core::{Arguments, Request, RouteDescription, Value};

use crate::extract::FromRequest;
use crate::model::{Model, ToSchema};
use crate::rejection::ModelMismatch;
#[cfg(feature = "multipart")]
use crate::upload::reading_files;

/// A form body, like FastAPI's `Annotated[Model, Form()]`: each field of the model is a field of the form, urlencoded or, with the `multipart` feature, multipart.
///
/// A multipart body needs the `multipart` feature; without it the form is read only from an
/// urlencoded body, and any other answers 415. With it, a field of type `UploadFile` takes a
/// file, which makes the form multipart.
///
/// The model says what it does with a field it doesn't have: `#[serde(deny_unknown_fields)]`
/// refuses it with a 422 and `#[model(unknown_fields = "ignore")]` drops it. A model saying
/// neither makes adding the route fail with
/// [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Form<T>(pub T);

impl<T: Model + DeserializeOwned + Send> FromRequest for Form<T> {
    type Rejection = ModelMismatch;

    fn describe(description: RouteDescription) -> RouteDescription {
        description.form_body(T::schema())
    }

    fn from_request(
        _: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, ModelMismatch>> + Send {
        // the core answers 422 before this runs when a required field is missing
        let body = arguments.body().unwrap_or(&Value::Null);
        #[cfg(feature = "multipart")]
        let read = reading_files(arguments.files(), || T::deserialize(body));
        #[cfg(not(feature = "multipart"))]
        let read = T::deserialize(body);
        ready(read.map(Self).map_err(ModelMismatch::new::<T>))
    }
}
