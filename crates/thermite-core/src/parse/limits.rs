const DEFAULT_QUERY_PARAMETER_LIMIT: usize = 1000;
// Starlette's limits for `request.form()`, which FastAPI keeps
const DEFAULT_FORM_FIELD_LIMIT: usize = 1000;
#[cfg(feature = "multipart")]
const DEFAULT_FILE_LIMIT: usize = 1000;
const DEFAULT_FIELD_SIZE_LIMIT: usize = 1024 * 1024;
#[cfg(feature = "multipart")]
const DEFAULT_FILE_SIZE_LIMIT: usize = 1024 * 1024;
// Starlette's spool size for an UploadFile, here for all the files of a form
#[cfg(feature = "multipart")]
const DEFAULT_FILE_MEMORY_LIMIT: usize = 1024 * 1024;
#[cfg(feature = "multipart")]
const DEFAULT_PART_HEADER_SIZE_LIMIT: usize = 16 * 1024;
const DEFAULT_ERROR_LIMIT: usize = 100;
const DEFAULT_ERROR_INPUT_SIZE_LIMIT: usize = 1024;
const DEFAULT_ERROR_LOCATION_SIZE_LIMIT: usize = 1024;

/// How much of a query string or form body the router reads before it refuses the request, and
/// how much of the request a 422 answering it reports.
///
/// Each limit holds on its own: a request past a count limit answers 400, one past a size limit
/// 413. A limit of 0 refuses every query parameter, field or file, or every byte of one. The
/// error limits only shorten a 422, which still answers a request that fails validation.
///
/// A set records which limits were given: one left unset is the default where nothing else
/// sets it, and is taken from another set by [`or`](Self::or), as a route takes the limits it
/// leaves unset from the router's.
///
/// ```
/// use thermite_core::InputLimits;
///
/// let limits = InputLimits::default()
///     .with_form_field_limit(10)
///     .with_field_size_limit(20 * 1024);
/// assert_eq!(limits.form_field_limit(), 10);
/// assert_eq!(limits.query_parameter_limit(), 1000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct InputLimits {
    query_parameters: Option<usize>,
    form_fields: Option<usize>,
    #[cfg(feature = "multipart")]
    files: Option<usize>,
    field_size: Option<usize>,
    #[cfg(feature = "multipart")]
    file_size: Option<usize>,
    #[cfg(feature = "multipart")]
    file_memory: Setting,
    #[cfg(feature = "multipart")]
    part_header_size: Option<usize>,
    errors: Option<usize>,
    error_input_size: Option<usize>,
    error_location_size: Option<usize>,
}

// a limit that `None` turns off, told apart from one left unset
#[cfg(feature = "multipart")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Setting {
    #[default]
    Unset,
    Set(Option<usize>),
}

#[cfg(feature = "multipart")]
impl Setting {
    const fn or(self, outer: Self) -> Self {
        match self {
            Self::Set(_) => self,
            Self::Unset => outer,
        }
    }
}

impl InputLimits {
    /// These limits, with each one left unset here taken from `outer`.
    ///
    /// ```
    /// use thermite_core::InputLimits;
    ///
    /// let app = InputLimits::default().with_query_parameter_limit(10);
    /// let route = InputLimits::default().with_field_size_limit(20 * 1024);
    /// let merged = route.or(app);
    /// assert_eq!(merged.query_parameter_limit(), 10);
    /// assert_eq!(merged.field_size_limit(), 20 * 1024);
    /// assert_eq!(merged.form_field_limit(), 1000);
    /// ```
    #[must_use]
    pub const fn or(self, outer: Self) -> Self {
        Self {
            query_parameters: either(self.query_parameters, outer.query_parameters),
            form_fields: either(self.form_fields, outer.form_fields),
            #[cfg(feature = "multipart")]
            files: either(self.files, outer.files),
            field_size: either(self.field_size, outer.field_size),
            #[cfg(feature = "multipart")]
            file_size: either(self.file_size, outer.file_size),
            #[cfg(feature = "multipart")]
            file_memory: self.file_memory.or(outer.file_memory),
            #[cfg(feature = "multipart")]
            part_header_size: either(self.part_header_size, outer.part_header_size),
            errors: either(self.errors, outer.errors),
            error_input_size: either(self.error_input_size, outer.error_input_size),
            error_location_size: either(self.error_location_size, outer.error_location_size),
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
    #[cfg(feature = "multipart")]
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
    #[cfg(feature = "multipart")]
    #[must_use]
    pub const fn with_file_size_limit(mut self, bytes: usize) -> Self {
        self.file_size = Some(bytes);
        self
    }

    /// The most bytes of the files of a multipart form kept in memory, all of them together, 1 MiB by default.
    ///
    /// A file that would go past it is written to a temporary file instead, for a route that
    /// takes files; a file sent to a route that takes none answers 413. `None` keeps every file
    /// in memory, bounded only by the other limits. Text fields don't count against it: like
    /// an urlencoded form's, they are bounded by the field count and size limits.
    #[cfg(feature = "multipart")]
    #[must_use]
    pub fn with_file_memory_limit(mut self, bytes: impl Into<Option<usize>>) -> Self {
        self.file_memory = Setting::Set(bytes.into());
        self
    }

    /// The most bytes of a multipart body read before a part's content, 16 KiB by default: the preamble before the first part, or a part's boundary line and headers.
    ///
    /// A body that sends more without a part's content answers 413, so the parser never holds
    /// or searches more than this while it looks for where a part starts.
    #[cfg(feature = "multipart")]
    #[must_use]
    pub const fn with_part_header_size_limit(mut self, bytes: usize) -> Self {
        self.part_header_size = Some(bytes);
        self
    }

    /// The most errors a 422 lists, 100 by default.
    ///
    /// Validating the parameters, and then the body, each stops once it has found that many, so
    /// a body of many invalid items costs no more than the errors listed. The errors kept are the first found, in FastAPI's order; with
    /// a limit of 0 the 422's `detail` is empty.
    #[must_use]
    pub const fn with_error_limit(mut self, limit: usize) -> Self {
        self.errors = Some(limit);
        self
    }

    /// The largest `input` a 422 echoes for one error, in bytes of JSON, 1 KiB by default.
    ///
    /// An input past it is cut to fit and keeps its type: a string ends at the last whole
    /// character that fits, and an array or object keeps the items or members that fit before
    /// the first that doesn't, itself cut. A number, boolean or `null` that doesn't fit is echoed
    /// as `null`, so a limit under 4 bytes may still echo 4. A password is echoed as
    /// `"**********"` before it is measured.
    #[must_use]
    pub const fn with_error_input_size_limit(mut self, bytes: usize) -> Self {
        self.error_input_size = Some(bytes);
        self
    }

    /// The largest `loc` a 422 gives for one error, in bytes of JSON, 1 KiB by default.
    ///
    /// Only the keys the client sent, a map's keys and the names of fields or query parameters
    /// the route doesn't have, are cut: the longest first, each to the same length, at the last whole character
    /// that fits. The source, the field names the route declares and the indexes are always
    /// kept whole, so a `loc` of those alone may be longer.
    #[must_use]
    pub const fn with_error_location_size_limit(mut self, bytes: usize) -> Self {
        self.error_location_size = Some(bytes);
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
    #[cfg(feature = "multipart")]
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
    #[cfg(feature = "multipart")]
    #[must_use]
    pub const fn file_size_limit(&self) -> usize {
        set_or(self.file_size, DEFAULT_FILE_SIZE_LIMIT)
    }

    /// The most bytes of the files of a multipart form kept in memory, or `None` for no limit.
    #[cfg(feature = "multipart")]
    #[must_use]
    pub const fn file_memory_limit(&self) -> Option<usize> {
        match self.file_memory {
            Setting::Set(bytes) => bytes,
            Setting::Unset => Some(DEFAULT_FILE_MEMORY_LIMIT),
        }
    }

    /// The most bytes of a multipart body read before a part's content.
    #[cfg(feature = "multipart")]
    #[must_use]
    pub const fn part_header_size_limit(&self) -> usize {
        set_or(self.part_header_size, DEFAULT_PART_HEADER_SIZE_LIMIT)
    }

    /// The most errors a 422 lists.
    #[must_use]
    pub const fn error_limit(&self) -> usize {
        set_or(self.errors, DEFAULT_ERROR_LIMIT)
    }

    /// The largest `input` a 422 echoes for one error, in bytes of JSON.
    #[must_use]
    pub const fn error_input_size_limit(&self) -> usize {
        set_or(self.error_input_size, DEFAULT_ERROR_INPUT_SIZE_LIMIT)
    }

    /// The largest `loc` a 422 gives for one error, in bytes of JSON.
    #[must_use]
    pub const fn error_location_size_limit(&self) -> usize {
        set_or(self.error_location_size, DEFAULT_ERROR_LOCATION_SIZE_LIMIT)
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
            .with_field_size_limit(4)
            .with_error_limit(6)
            .with_error_input_size_limit(7)
            .with_error_location_size_limit(8);

        assert_eq!(
            [
                limits.query_parameter_limit(),
                limits.form_field_limit(),
                limits.field_size_limit(),
                limits.error_limit(),
                limits.error_input_size_limit(),
                limits.error_location_size_limit(),
            ],
            [1, 2, 4, 6, 7, 8]
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn each_file_setter_changes_only_its_own_limit() {
        let limits = InputLimits::default()
            .with_file_limit(3)
            .with_file_size_limit(5);

        assert_eq!([limits.file_limit(), limits.file_size_limit()], [3, 5]);
        assert_eq!(limits.form_field_limit(), 1000);
        assert_eq!(limits.field_size_limit(), 1024 * 1024);
    }

    #[test]
    fn defaults_to_starlette_limits() {
        let limits = InputLimits::default();

        assert_eq!(limits.query_parameter_limit(), 1000);
        assert_eq!(limits.form_field_limit(), 1000);
        assert_eq!(limits.field_size_limit(), 1024 * 1024);
        assert_eq!(limits.error_limit(), 100);
        assert_eq!(limits.error_input_size_limit(), 1024);
        assert_eq!(limits.error_location_size_limit(), 1024);
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn defaults_to_starlette_file_limits_and_a_file_as_large_as_a_field() {
        let limits = InputLimits::default();

        assert_eq!(limits.file_limit(), 1000);
        assert_eq!(limits.file_size_limit(), 1024 * 1024);
    }

    #[test]
    fn takes_each_limit_left_unset_from_the_outer_set() {
        let outer = InputLimits::default()
            .with_query_parameter_limit(10)
            .with_form_field_limit(20)
            .with_error_limit(30);
        let inner = InputLimits::default()
            .with_form_field_limit(2)
            .with_field_size_limit(5)
            .with_error_input_size_limit(40)
            .with_error_location_size_limit(50);

        let merged = inner.or(outer);

        assert_eq!(merged.error_limit(), 30);
        assert_eq!(merged.error_input_size_limit(), 40);
        assert_eq!(merged.error_location_size_limit(), 50);

        assert_eq!(merged.query_parameter_limit(), 10);
        assert_eq!(merged.form_field_limit(), 2);
        assert_eq!(merged.field_size_limit(), 5);
        assert_eq!(InputLimits::default().or(outer), outer);
        assert_eq!(outer.or(InputLimits::default()), outer);
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn takes_each_file_limit_left_unset_from_the_outer_set() {
        let outer = InputLimits::default()
            .with_file_limit(20)
            .with_file_size_limit(30);
        let inner = InputLimits::default().with_file_limit(2);

        let merged = inner.or(outer);

        assert_eq!(merged.file_limit(), 2);
        assert_eq!(merged.file_size_limit(), 30);
        assert_eq!(
            InputLimits::default().or(inner).file_size_limit(),
            1024 * 1024
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn reads_16_kib_before_a_part_unless_set_and_takes_it_from_the_outer_set() {
        let outer = InputLimits::default().with_part_header_size_limit(100);

        assert_eq!(InputLimits::default().part_header_size_limit(), 16 * 1024);
        assert_eq!(
            InputLimits::default().or(outer).part_header_size_limit(),
            100
        );
        assert_eq!(
            InputLimits::default()
                .with_part_header_size_limit(5)
                .or(outer)
                .part_header_size_limit(),
            5
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn keeps_a_mebibyte_of_a_forms_files_in_memory_unless_turned_off_explicitly() {
        let off = InputLimits::default().with_file_memory_limit(None);
        let small = InputLimits::default().with_file_memory_limit(10);

        assert_eq!(
            InputLimits::default().file_memory_limit(),
            Some(1024 * 1024)
        );
        assert_eq!(small.file_memory_limit(), Some(10));
        assert_eq!(off.file_memory_limit(), None);
        assert_eq!(off.or(small).file_memory_limit(), None);
        assert_eq!(InputLimits::default().or(off).file_memory_limit(), None);
        assert_eq!(small.or(off).file_memory_limit(), Some(10));
    }

    #[test]
    fn a_limit_set_to_its_default_is_kept_over_the_outer_set() {
        let outer = InputLimits::default().with_query_parameter_limit(10);
        let inner = InputLimits::default().with_query_parameter_limit(1000);

        assert_eq!(inner.or(outer).query_parameter_limit(), 1000);
    }
}
