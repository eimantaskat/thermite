use std::any::{Any, type_name};
use std::future::{Future, ready};
use std::marker::PhantomData;

use http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thermite_core::{
    Arguments, BodyDecoder, Request, Response, ResponseDescription, RouteDescription, Schema,
    Value, deserialize_checked,
};

use crate::extract::{FromRequest, OptionalFromRequest};
use crate::model::ToSchema;
use crate::rejection::ModelMismatch;
use crate::response::{IntoResponse, internal_server_error, returned_data, with_content_type};

/// A JSON body: as an argument, the request body validated against `T`'s model; as an output, `T` answered as JSON.
///
/// Every model read from the body, `T` and each one inside it, says what it does with a field
/// it doesn't have: `#[serde(deny_unknown_fields)]` refuses it with a 422 and
/// `#[model(unknown_fields = "ignore")]` drops it. A model saying neither makes adding the
/// route fail with [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen);
/// a model only answered needs neither.
///
/// ```
/// use serde::{Deserialize, Serialize};
/// use thermite::{Json, Model, post};
///
/// #[derive(Deserialize, Serialize, Model)]
/// #[serde(deny_unknown_fields)]
/// struct Item {
///     name: String,
///     price: f64,
/// }
///
/// #[post("/items")]
/// async fn create_item(Json(item): Json<Item>) -> Json<Item> {
///     Json(item)
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Json<T>(pub T);

impl<T: ToSchema + DeserializeOwned + Send + 'static> FromRequest for Json<T> {
    type Rejection = ModelMismatch;

    fn describe(description: RouteDescription) -> RouteDescription {
        description.body_with_decoder(T::schema(), Serde::<T>(PhantomData))
    }

    fn from_request(
        _: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Self, ModelMismatch>> + Send {
        // the core answers 422 before this runs when the declared body is missing
        ready(read_body(arguments).unwrap_or_else(|| deserialize(&Value::Null)))
    }
}

// like FastAPI's `item: Item | None = None` an empty body is none, but a `null` one is validated against `T`
impl<T: ToSchema + DeserializeOwned + Send + 'static> OptionalFromRequest for Json<T> {
    type Rejection = ModelMismatch;

    fn describe_optional(description: RouteDescription) -> RouteDescription {
        description.optional_body_with_decoder(T::schema(), Serde::<T>(PhantomData))
    }

    fn from_request_optional(
        _: &Request,
        arguments: &Arguments,
    ) -> impl Future<Output = Result<Option<Self>, ModelMismatch>> + Send {
        ready(read_body(arguments).transpose())
    }
}

// the body the core decoded or validated, or `None` when the request has none
fn read_body<T: DeserializeOwned + 'static>(
    arguments: &Arguments,
) -> Option<Result<Json<T>, ModelMismatch>> {
    if let Some(decoded) = arguments
        .take_decoded_body()
        .and_then(|decoded| decoded.downcast::<T>().ok())
    {
        return Some(Ok(Json(*decoded)));
    }
    arguments.body().map(deserialize)
}

fn deserialize<T: DeserializeOwned>(body: &Value) -> Result<Json<T>, ModelMismatch> {
    T::deserialize(body)
        .map(Json)
        .map_err(ModelMismatch::new::<T>)
}

// serde reads through the schema, so it takes only a body validation would accept
struct Serde<T>(PhantomData<fn() -> T>);

impl<T: DeserializeOwned + Send + 'static> BodyDecoder for Serde<T> {
    fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
        let decoded: T = deserialize_checked(schema, body)?;
        Some(Box::new(decoded))
    }

    fn checks_schema(&self) -> bool {
        true
    }
}

impl<T: Serialize + ToSchema> IntoResponse for Json<T> {
    fn describe() -> Vec<ResponseDescription> {
        vec![ResponseDescription::success(StatusCode::OK).with_schema(T::schema())]
    }

    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(body) => returned_data(with_content_type(
                Response::new(body.into()),
                "application/json",
            )),
            Err(error) => {
                tracing::error!("`{}` does not serialize to JSON: {error}", type_name::<T>());
                internal_server_error()
            }
        }
    }
}
