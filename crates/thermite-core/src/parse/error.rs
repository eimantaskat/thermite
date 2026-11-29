use std::fmt;

use http::StatusCode;

// a request's head or body refused before its values can be validated
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum InputError {
    #[error("Missing boundary in multipart.")]
    MissingBoundary,
    #[error("Invalid multipart data.")]
    InvalidMultipart,
    #[error("The Content-Disposition header field \"name\" must be provided.")]
    MissingName,
    #[error("Too many query parameters. Maximum number of query parameters is {0}.")]
    TooManyQueryParameters(usize),
    #[error("Too many fields. Maximum number of fields is {0}.")]
    TooManyFields(usize),
    #[error("Too many files. Maximum number of files is {0}.")]
    TooManyFiles(usize),
    #[error("Part exceeded maximum size of {}.", Size(*.0))]
    FieldTooLarge(usize),
    #[error("File exceeded maximum size of {}.", Size(*.0))]
    FileTooLarge(usize),
    #[error("The {0} header must be sent only once.")]
    RepeatedHeader(&'static str),
}

impl InputError {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::FieldTooLarge(_) | Self::FileTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

// in KB as Starlette writes it when the limit is whole kibibytes, so its default reads the same
struct Size(usize);

impl fmt::Display for Size {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 > 0 && self.0.is_multiple_of(1024) {
            write!(formatter, "{}KB", self.0 / 1024)
        } else {
            write!(formatter, "{} bytes", self.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_starlette_says_at_its_defaults() {
        assert_eq!(
            InputError::TooManyFiles(1000).to_string(),
            "Too many files. Maximum number of files is 1000."
        );
        assert_eq!(
            InputError::FieldTooLarge(1024 * 1024).to_string(),
            "Part exceeded maximum size of 1024KB."
        );
    }

    #[test]
    fn writes_a_size_that_is_not_whole_kibibytes_in_bytes() {
        assert_eq!(
            InputError::FileTooLarge(1500).to_string(),
            "File exceeded maximum size of 1500 bytes."
        );
        assert_eq!(
            InputError::FileTooLarge(0).to_string(),
            "File exceeded maximum size of 0 bytes."
        );
    }

    #[test]
    fn answers_413_past_a_size_and_400_otherwise() {
        assert_eq!(
            InputError::FieldTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            InputError::FileTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        for error in [
            InputError::MissingBoundary,
            InputError::InvalidMultipart,
            InputError::MissingName,
            InputError::TooManyQueryParameters(1),
            InputError::TooManyFields(1),
            InputError::TooManyFiles(1),
        ] {
            assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{error}");
        }
    }
}
