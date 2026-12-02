use std::borrow::Cow;

use http::StatusCode;

use crate::schema::Schema;

/// A response a route may answer, as the docs list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseDescription {
    status: StatusCode,
    description: Described,
    schema: Option<Schema>,
    media_type: Cow<'static, str>,
}

// the route's own success takes the route's response description, known only once the route is whole
#[derive(Debug, Clone, PartialEq, Eq)]
enum Described {
    Given(String),
    Success,
}

#[cfg(feature = "openapi")]
/// What the docs call a route's success unless the route says otherwise, as in FastAPI.
pub(crate) const SUCCESSFUL_RESPONSE: &str = "Successful Response";

impl ResponseDescription {
    /// A response with `status` and a description; without a schema it has no body, like a 204.
    #[must_use]
    pub fn new(status: StatusCode, description: impl Into<String>) -> Self {
        Self::described(status, Described::Given(description.into()))
    }

    /// The route's own success at `status`, described as the route's response description says, `Successful Response` unless set.
    ///
    /// This is what a handler's return type lists, so that FastAPI's `response_description`
    /// can change it:
    ///
    /// ```
    /// use http::{Method, StatusCode};
    /// use thermite_core::{ResponseDescription, RouteDescription, Schema};
    ///
    /// let description = RouteDescription::new(Method::GET, "/items")
    ///     .response(ResponseDescription::success(StatusCode::OK).with_schema(Schema::string()))
    ///     .with_response_description("The items");
    /// ```
    #[must_use]
    pub fn success(status: StatusCode) -> Self {
        Self::described(status, Described::Success)
    }

    fn described(status: StatusCode, description: Described) -> Self {
        Self {
            status,
            description,
            schema: None,
            media_type: Cow::Borrowed("application/json"),
        }
    }

    /// Gives the response a JSON body of `schema`, or one of the media type [`with_media_type`](Self::with_media_type) sets.
    ///
    /// ```
    /// use thermite_core::{ResponseDescription, Schema};
    /// use http::StatusCode;
    ///
    /// // FastAPI's HTMLResponse as a response_class
    /// let page = ResponseDescription::new(StatusCode::OK, "Successful Response")
    ///     .with_schema(Schema::string())
    ///     .with_media_type("text/html");
    /// ```
    #[must_use]
    pub fn with_schema(mut self, schema: Schema) -> Self {
        self.schema = Some(schema);
        self
    }

    /// Lists the body under `media_type` instead of `application/json`, as FastAPI's `response_class` does.
    ///
    /// Without a schema, the media type is listed with nothing under it, such as an `image/png`.
    #[must_use]
    pub fn with_media_type(mut self, media_type: impl Into<Cow<'static, str>>) -> Self {
        self.media_type = media_type.into();
        self
    }

    /// Moves the response to `status`.
    #[must_use]
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// The response's status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    #[cfg(feature = "openapi")]
    // `success` describes the route's own success
    pub(crate) fn description<'text>(&'text self, success: &'text str) -> &'text str {
        match &self.description {
            Described::Given(text) => text,
            Described::Success => success,
        }
    }

    pub(crate) fn schema(&self) -> Option<&Schema> {
        self.schema.as_ref()
    }

    #[cfg(feature = "openapi")]
    pub(crate) fn media_type(&self) -> &str {
        &self.media_type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "openapi")]
    #[test]
    fn the_route_success_takes_the_description_it_is_given() {
        let success = ResponseDescription::success(StatusCode::CREATED);
        let given = ResponseDescription::new(StatusCode::CREATED, "Made");

        assert_eq!(success.description("The item"), "The item");
        assert_eq!(given.description("The item"), "Made");
    }

    #[test]
    fn a_new_status_keeps_the_description_and_body() {
        let success = ResponseDescription::new(StatusCode::OK, "Successful Response")
            .with_schema(Schema::integer());

        let moved = success.with_status(StatusCode::CREATED);

        assert_eq!(moved.status(), StatusCode::CREATED);
        #[cfg(feature = "openapi")]
        assert_eq!(
            moved.description(SUCCESSFUL_RESPONSE),
            "Successful Response"
        );
        assert_eq!(moved.schema(), Some(&Schema::integer()));
    }
}
