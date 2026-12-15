/// What is wrong with a schema, wherever it is used.
///
/// A route turns it into a [`RouteError`](crate::RouteError) naming the route and where the schema sits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaProblem {
    /// An object with the same field twice.
    #[error("has the field `{name}` more than once in one object")]
    DuplicateField {
        /// The field's name.
        name: String,
    },
    /// Two different models with the same name.
    #[error("uses two different models named `{name}`")]
    ModelNameConflict {
        /// The model's name.
        name: String,
    },
    /// A reference to a model that the schema does not define.
    #[error("refers to the model `{name}` outside any model of that name")]
    UnresolvedReference {
        /// The model's name.
        name: String,
    },
    /// A field default that its own schema refuses.
    #[error("has a default for `{name}` that is not a valid value of its schema")]
    InvalidDefault {
        /// The field's name.
        name: String,
    },
    /// A constraint on a type it does not apply to, or with a value it cannot take.
    #[error("has an invalid constraint: {reason}")]
    InvalidConstraint {
        /// What is wrong, naming the constraint and the field holding it.
        reason: String,
    },
}
