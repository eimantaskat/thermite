use std::borrow::Cow;
use std::cell::Cell;
use std::future::{Future, ready};

use serde::de::value::MapDeserializer;
use serde::de::{self, DeserializeOwned, Deserializer, Visitor};
use serde::forward_to_deserialize_any;
use thermite_core::{
    Arguments, Field, Parameter, ParameterLocation, Request, RouteDescription, Value,
};

use crate::extract::FromRequest;
use crate::model::Model;
use crate::rejection::ModelMismatch;
use crate::requirements::Requirements;

macro_rules! parameter_extractors {
    ($($(#[$attribute:meta])* $extractor:ident),*) => {
        $(
            $(#[$attribute])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
            pub struct $extractor<T>(pub T);

            impl<T: Model + DeserializeOwned + Send> FromRequest for $extractor<T> {
                type Rejection = ModelMismatch;

                fn describe(description: RouteDescription) -> RouteDescription {
                    describe_fields::<T>(description, ParameterLocation::$extractor)
                }

                fn require(requirements: &mut Requirements) {
                    requirements.read_parameter_model::<T>(ParameterLocation::$extractor);
                }

                fn from_request(
                    _: &Request,
                    arguments: &Arguments,
                ) -> impl Future<Output = Result<Self, ModelMismatch>> + Send {
                    ready(read_fields(arguments, ParameterLocation::$extractor).map(Self))
                }
            }
        )*
    };
}

parameter_extractors!(
    /// The extractor of path parameters, a model whose fields take the `{name}` segments of their names.
    ///
    /// ```
    /// use serde::Deserialize;
    /// use thermite::{Model, Path, get};
    ///
    /// #[derive(Deserialize, Model)]
    /// #[serde(deny_unknown_fields)]
    /// struct ItemPath {
    ///     item_id: i64,
    /// }
    ///
    /// #[get("/items/{item_id}")]
    /// async fn read_item(Path(ItemPath { item_id }): Path<ItemPath>) -> String {
    ///     format!("item {item_id}")
    /// }
    /// ```
    Path,
    /// The extractor of query parameters, a model whose fields are the parameters, like FastAPI's query parameters.
    ///
    /// A field that is an `Option` is optional, and `#[model(default = ...)]` gives a default.
    /// A model with `#[serde(deny_unknown_fields)]` refuses a query parameter nothing the route
    /// reads declares, as [`RouteDescription::forbid_unknown_query_parameters`] describes, and
    /// one with `#[model(unknown_fields = "ignore")]` drops it; a model with neither makes adding
    /// the route fail with [`RouteError::UnknownFieldsNotChosen`](crate::RouteError::UnknownFieldsNotChosen).
    ///
    /// ```
    /// use serde::Deserialize;
    /// use thermite::{Model, Query, get};
    ///
    /// #[derive(Deserialize, Model)]
    /// #[serde(deny_unknown_fields)]
    /// struct Search {
    ///     q: Option<String>,
    ///     #[model(default = 10)]
    ///     limit: i64,
    /// }
    ///
    /// #[get("/items")]
    /// async fn read_items(Query(search): Query<Search>) -> String {
    ///     format!("{:?}, at most {}", search.q, search.limit)
    /// }
    /// ```
    Query,
    /// The extractor of header parameters, a model whose fields are the headers.
    ///
    /// As in FastAPI, an underscore in a field's name reads a hyphen, so `user_agent` reads
    /// `User-Agent`, and names match without regard to case. Headers the model doesn't have are
    /// dropped, since requests carry many no route declares, so the model needs no
    /// `#[model(unknown_fields = "ignore")]`, and one forbidding them stops the app starting.
    Header,
    /// The extractor of cookie parameters, a model whose fields are the cookies.
    ///
    /// Cookies the model doesn't have are dropped, since browsers send many no route declares,
    /// so the model needs no `#[model(unknown_fields = "ignore")]`, and one forbidding them stops
    /// the app starting.
    Cookie
);

// like FastAPI's Header, the field `user_agent` reads the header `user-agent`
fn name_in_request(location: ParameterLocation, field_name: &str) -> Cow<'_, str> {
    match location {
        ParameterLocation::Header => Cow::Owned(field_name.replace('_', "-")),
        _ => Cow::Borrowed(field_name),
    }
}

fn describe_fields<T: Model>(
    description: RouteDescription,
    location: ParameterLocation,
) -> RouteDescription {
    let description = T::fields()
        .into_iter()
        .fold(description, |description, field| {
            let name = name_in_request(location, field.name()).into_owned();
            description.parameter(Parameter::new(location, field.with_name(name)))
        });
    if location == ParameterLocation::Query {
        description.query_model(T::name(), T::unknown_fields())
    } else {
        description
    }
}

fn read_fields<T: Model + DeserializeOwned>(
    arguments: &Arguments,
    location: ParameterLocation,
) -> Result<T, ModelMismatch> {
    T::deserialize(Parameters {
        arguments,
        location,
        fields: T::fields,
    })
    .map_err(ModelMismatch::new::<T>)
}

// the names a `Deserialize` reads a struct by, found without a request; `None` for one that asks for anything else
pub(crate) fn serde_field_names<T: DeserializeOwned>() -> Option<&'static [&'static str]> {
    let found = Cell::new(None);
    // the probe always fails, so whatever `T` does with the error is never seen
    let _ = T::deserialize(Probe(&found));
    found.get()
}

struct Probe<'found>(&'found Cell<Option<&'static [&'static str]>>);

impl<'de> Deserializer<'de> for Probe<'_> {
    type Error = serde::de::value::Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        names: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.set(Some(names));
        Err(de::Error::custom("probed"))
    }

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("probed"))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map enum identifier ignored_any
    }
}

// a model's parameters, read like an object by the names serde asks for, or else by the model's fields
struct Parameters<'de> {
    arguments: &'de Arguments,
    location: ParameterLocation,
    fields: fn() -> Vec<Field>,
}

impl<'de> Parameters<'de> {
    // pairs of field names and borrowed values deserialize like an object, without copying the values
    fn read<'name, V: Visitor<'de>>(
        &self,
        names: impl Iterator<Item = &'name str>,
        visitor: V,
    ) -> Result<V::Value, serde_json::Error> {
        let values = names.filter_map(|name| self.value(name).map(|value| (name, value)));
        let mut map = MapDeserializer::new(values);
        let value = visitor.visit_map(&mut map)?;
        map.end()?;
        Ok(value)
    }

    fn value(&self, name: &str) -> Option<&'de Value> {
        self.arguments
            .parameter(self.location, &name_in_request(self.location, name))
    }
}

impl<'de> Deserializer<'de> for Parameters<'de> {
    type Error = serde_json::Error;

    // a derived `Deserialize` names its fields here, so the model's need not be built for each request
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        names: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.read(names.iter().copied(), visitor)
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let fields = (self.fields)();
        self.read(fields.iter().map(Field::name), visitor)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map enum identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use http::Method;
    use thermite_core::{Field, Schema};

    use super::*;
    use crate::model::ToSchema;

    struct Client;

    impl Model for Client {
        fn fields() -> Vec<Field> {
            vec![
                Field::new("user_agent", String::schema()),
                Field::new("x_tag", Vec::<String>::schema()).optional(),
            ]
        }
    }

    fn described(location: ParameterLocation) -> RouteDescription {
        let description = RouteDescription::new(Method::GET, "/items/{user_agent}");
        describe_fields::<Client>(description, location)
    }

    #[test]
    fn declares_each_field_in_its_location() {
        let path = RouteDescription::new(Method::GET, "/items/{user_agent}")
            .parameter(Parameter::path("user_agent", Schema::string()))
            .parameter(Parameter::path("x_tag", Schema::array(Schema::string())).optional());

        assert_eq!(described(ParameterLocation::Path), path);
    }

    #[test]
    fn declares_header_fields_with_hyphens_like_fastapi() {
        let header = RouteDescription::new(Method::GET, "/items/{user_agent}")
            .parameter(Parameter::header("user-agent", Schema::string()))
            .parameter(Parameter::header("x-tag", Schema::array(Schema::string())).optional());

        assert_eq!(described(ParameterLocation::Header), header);
    }
}
