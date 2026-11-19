use http::StatusCode;

use crate::schema::Schema;

/// A response a route may answer, as the docs list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseDescription {
    status: StatusCode,
    description: String,
    schema: Option<Schema>,
}

impl ResponseDescription {
    /// A response with `status` and a description; without a schema it has no body, like a 204.
    #[must_use]
    pub fn new(status: StatusCode, description: impl Into<String>) -> Self {
        Self {
            status,
            description: description.into(),
            schema: None,
        }
    }

    /// Gives the response a JSON body of `schema`.
    #[must_use]
    pub fn with_schema(mut self, schema: Schema) -> Self {
        self.schema = Some(schema);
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

    pub(crate) fn description(&self) -> &str {
        &self.description
    }

    pub(crate) fn schema(&self) -> Option<&Schema> {
        self.schema.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_status_keeps_the_description_and_body() {
        let success = ResponseDescription::new(StatusCode::OK, "Successful Response")
            .with_schema(Schema::integer());

        let moved = success.with_status(StatusCode::CREATED);

        assert_eq!(moved.status(), StatusCode::CREATED);
        assert_eq!(moved.description(), "Successful Response");
        assert_eq!(moved.schema(), Some(&Schema::integer()));
    }
}
