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
/// ```
/// use thermite_core::InputLimits;
///
/// let limits = InputLimits::default()
///     .with_file_limit(10)
///     .with_file_size_limit(20 * 1024 * 1024);
/// assert_eq!(limits.file_limit(), 10);
/// assert_eq!(limits.form_field_limit(), 1000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputLimits {
    query_parameters: usize,
    form_fields: usize,
    files: usize,
    field_size: usize,
    file_size: usize,
}

impl Default for InputLimits {
    fn default() -> Self {
        Self {
            query_parameters: DEFAULT_QUERY_PARAMETER_LIMIT,
            form_fields: DEFAULT_FORM_FIELD_LIMIT,
            files: DEFAULT_FILE_LIMIT,
            field_size: DEFAULT_FIELD_SIZE_LIMIT,
            file_size: DEFAULT_FILE_SIZE_LIMIT,
        }
    }
}

impl InputLimits {
    /// The most name and value pairs read from a query string, 1,000 by default.
    #[must_use]
    pub const fn with_query_parameter_limit(mut self, limit: usize) -> Self {
        self.query_parameters = limit;
        self
    }

    /// The most fields read from a form body that aren't files, urlencoded or multipart, 1,000 by default.
    #[must_use]
    pub const fn with_form_field_limit(mut self, limit: usize) -> Self {
        self.form_fields = limit;
        self
    }

    /// The most files read from a multipart body, 1,000 by default.
    #[must_use]
    pub const fn with_file_limit(mut self, limit: usize) -> Self {
        self.files = limit;
        self
    }

    /// The largest form field that isn't a file, in bytes, 1 MiB by default: a multipart text part as sent, an urlencoded value once decoded.
    #[must_use]
    pub const fn with_field_size_limit(mut self, bytes: usize) -> Self {
        self.field_size = bytes;
        self
    }

    /// The largest file in a multipart body, in bytes, 1 MiB by default.
    ///
    /// A file is also bounded by the server's body limit, so raising this past it lets no larger file in.
    #[must_use]
    pub const fn with_file_size_limit(mut self, bytes: usize) -> Self {
        self.file_size = bytes;
        self
    }

    /// The most name and value pairs read from a query string.
    #[must_use]
    pub const fn query_parameter_limit(&self) -> usize {
        self.query_parameters
    }

    /// The most fields read from a form body that aren't files.
    #[must_use]
    pub const fn form_field_limit(&self) -> usize {
        self.form_fields
    }

    /// The most files read from a multipart body.
    #[must_use]
    pub const fn file_limit(&self) -> usize {
        self.files
    }

    /// The largest form field that isn't a file, in bytes.
    #[must_use]
    pub const fn field_size_limit(&self) -> usize {
        self.field_size
    }

    /// The largest file in a multipart body, in bytes.
    #[must_use]
    pub const fn file_size_limit(&self) -> usize {
        self.file_size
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
}
