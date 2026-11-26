const DEFAULT_QUERY_PARAMETER_LIMIT: usize = 1000;
// Starlette's limits for `request.form()`, which FastAPI keeps
const DEFAULT_FORM_FIELD_LIMIT: usize = 1000;
const DEFAULT_FILE_LIMIT: usize = 1000;
const DEFAULT_FIELD_SIZE_LIMIT: usize = 1024 * 1024;
const DEFAULT_FILE_SIZE_LIMIT: usize = 1024 * 1024;

/// How much of a query string or form body the router reads before it refuses the request.
///
/// Each limit holds on its own: a request past a count limit answers 400, one past a size limit
/// 413. A limit of 0 refuses every query parameter, field or file, or every byte of one.
///
/// A set records which limits were given: one left unset is the default where nothing else
/// sets it, and is taken from another set by [`or`](Self::or), as a route takes the limits it
/// leaves unset from the router's.
///
/// ```
/// use thermite_core::InputLimits;
///
/// let limits = InputLimits::default()
///     .with_file_limit(10)
///     .with_file_size_limit(20 * 1024 * 1024);
/// assert_eq!(limits.file_limit(), 10);
/// assert_eq!(limits.form_field_limit(), 1000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct InputLimits {
    query_parameters: Option<usize>,
    form_fields: Option<usize>,
    files: Option<usize>,
    field_size: Option<usize>,
    file_size: Option<usize>,
}

impl InputLimits {
    /// These limits, with each one left unset here taken from `outer`.
    ///
    /// ```
    /// use thermite_core::InputLimits;
    ///
    /// let app = InputLimits::default().with_query_parameter_limit(10);
    /// let route = InputLimits::default().with_file_size_limit(20 * 1024 * 1024);
    /// let merged = route.or(app);
    /// assert_eq!(merged.query_parameter_limit(), 10);
    /// assert_eq!(merged.file_size_limit(), 20 * 1024 * 1024);
    /// assert_eq!(merged.file_limit(), 1000);
    /// ```
    #[must_use]
    pub const fn or(self, outer: Self) -> Self {
        Self {
            query_parameters: either(self.query_parameters, outer.query_parameters),
            form_fields: either(self.form_fields, outer.form_fields),
            files: either(self.files, outer.files),
            field_size: either(self.field_size, outer.field_size),
            file_size: either(self.file_size, outer.file_size),
        }
    }

    /// The most name and value pairs read from a query string, 1,000 by default.
    #[must_use]
    pub const fn with_query_parameter_limit(mut self, limit: usize) -> Self {
        self.query_parameters = Some(limit);
        self
    }

    /// The most fields read from a form body that aren't files, urlencoded or multipart, 1,000 by default.
    #[must_use]
    pub const fn with_form_field_limit(mut self, limit: usize) -> Self {
        self.form_fields = Some(limit);
        self
    }

    /// The most files read from a multipart body, 1,000 by default.
    #[must_use]
    pub const fn with_file_limit(mut self, limit: usize) -> Self {
        self.files = Some(limit);
        self
    }

    /// The largest form field that isn't a file, in bytes, 1 MiB by default: a multipart text part as sent, an urlencoded value once decoded.
    #[must_use]
    pub const fn with_field_size_limit(mut self, bytes: usize) -> Self {
        self.field_size = Some(bytes);
        self
    }

    /// The largest file in a multipart body, in bytes, 1 MiB by default.
    ///
    /// A file is also bounded by the server's body limit, so raising this past it lets no larger file in.
    #[must_use]
    pub const fn with_file_size_limit(mut self, bytes: usize) -> Self {
        self.file_size = Some(bytes);
        self
    }

    /// The most name and value pairs read from a query string.
    #[must_use]
    pub const fn query_parameter_limit(&self) -> usize {
        set_or(self.query_parameters, DEFAULT_QUERY_PARAMETER_LIMIT)
    }

    /// The most fields read from a form body that aren't files.
    #[must_use]
    pub const fn form_field_limit(&self) -> usize {
        set_or(self.form_fields, DEFAULT_FORM_FIELD_LIMIT)
    }

    /// The most files read from a multipart body.
    #[must_use]
    pub const fn file_limit(&self) -> usize {
        set_or(self.files, DEFAULT_FILE_LIMIT)
    }

    /// The largest form field that isn't a file, in bytes.
    #[must_use]
    pub const fn field_size_limit(&self) -> usize {
        set_or(self.field_size, DEFAULT_FIELD_SIZE_LIMIT)
    }

    /// The largest file in a multipart body, in bytes.
    #[must_use]
    pub const fn file_size_limit(&self) -> usize {
        set_or(self.file_size, DEFAULT_FILE_SIZE_LIMIT)
    }
}

const fn either(inner: Option<usize>, outer: Option<usize>) -> Option<usize> {
    match inner {
        Some(limit) => Some(limit),
        None => outer,
    }
}

const fn set_or(limit: Option<usize>, default: usize) -> usize {
    match limit {
        Some(limit) => limit,
        None => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_setter_changes_only_its_own_limit() {
        let limits = InputLimits::default()
            .with_query_parameter_limit(1)
            .with_form_field_limit(2)
            .with_file_limit(3)
            .with_field_size_limit(4)
            .with_file_size_limit(5);

        assert_eq!(
            [
                limits.query_parameter_limit(),
                limits.form_field_limit(),
                limits.file_limit(),
                limits.field_size_limit(),
                limits.file_size_limit(),
            ],
            [1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn defaults_to_starlette_limits_and_a_file_as_large_as_a_field() {
        let limits = InputLimits::default();

        assert_eq!(limits.query_parameter_limit(), 1000);
        assert_eq!(limits.form_field_limit(), 1000);
        assert_eq!(limits.file_limit(), 1000);
        assert_eq!(limits.field_size_limit(), 1024 * 1024);
        assert_eq!(limits.file_size_limit(), 1024 * 1024);
    }

    #[test]
    fn takes_each_limit_left_unset_from_the_outer_set() {
        let outer = InputLimits::default()
            .with_query_parameter_limit(10)
            .with_file_limit(20);
        let inner = InputLimits::default()
            .with_file_limit(2)
            .with_file_size_limit(5);

        let merged = inner.or(outer);

        assert_eq!(merged.query_parameter_limit(), 10);
        assert_eq!(merged.file_limit(), 2);
        assert_eq!(merged.file_size_limit(), 5);
        assert_eq!(merged.form_field_limit(), 1000);
        assert_eq!(merged.field_size_limit(), 1024 * 1024);
        assert_eq!(InputLimits::default().or(outer), outer);
        assert_eq!(outer.or(InputLimits::default()), outer);
    }

    #[test]
    fn a_limit_set_to_its_default_is_kept_over_the_outer_set() {
        let outer = InputLimits::default().with_query_parameter_limit(10);
        let inner = InputLimits::default().with_query_parameter_limit(1000);

        assert_eq!(inner.or(outer).query_parameter_limit(), 1000);
    }
}
