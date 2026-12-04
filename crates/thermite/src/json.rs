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

use crate::extract::FromRequest;
use crate::model::ToSchema;
use crate::rejection::ModelMismatch;
use crate::response::{IntoResponse, internal_server_error, returned_data, with_content_type};

/// A JSON body: as an argument, the request body validated against `T`'s model; as an output, `T` answered as JSON.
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
        if let Some(decoded) = arguments
            .take_decoded_body()
            .and_then(|decoded| decoded.downcast::<T>().ok())
        {
            return ready(Ok(Self(*decoded)));
        }
        // the core answers 422 before this runs when the declared body is missing
        let body = arguments.body().unwrap_or(&Value::Null);
        ready(
            T::deserialize(body)
                .map(Self)
                .map_err(ModelMismatch::new::<T>),
        )
    }
}

// serde reads through the schema, so it takes only a body validation would accept, constraints aside, which the core keeps from the decoder
struct Serde<T>(PhantomData<fn() -> T>);

impl<T: DeserializeOwned + Send + 'static> BodyDecoder for Serde<T> {
    fn decode(&self, body: &[u8], schema: &Schema) -> Option<Box<dyn Any + Send>> {
        let decoded: T = deserialize_checked(schema, body)?;
        Some(Box::new(decoded))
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
