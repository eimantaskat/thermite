use std::fmt;

use http::StatusCode;

use super::percent::EncodingError;

// a request's head or body refused before its values can be validated
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum InputError {
    #[cfg(feature = "multipart")]
    #[error("Missing boundary in multipart.")]
    MissingBoundary,
    #[cfg(feature = "multipart")]
    #[error("Invalid multipart data.")]
    InvalidMultipart,
    #[cfg(feature = "multipart")]
    #[error("The Content-Disposition header field \"name\" must be provided.")]
    MissingName,
    #[error("Too many query parameters. Maximum number of query parameters is {0}.")]
    TooManyQueryParameters(usize),
    #[error("Too many fields. Maximum number of fields is {0}.")]
    TooManyFields(usize),
    #[cfg(feature = "multipart")]
    #[error("Too many files. Maximum number of files is {0}.")]
    TooManyFiles(usize),
    #[error("Part exceeded maximum size of {}.", Size(*.0))]
    FieldTooLarge(usize),
    #[cfg(feature = "multipart")]
    #[error("File exceeded maximum size of {}.", Size(*.0))]
    FileTooLarge(usize),
    #[cfg(feature = "multipart")]
    #[error("Files exceeded maximum size in memory of {}.", Size(*.0))]
    FilesTooLarge(usize),
    #[cfg(feature = "multipart")]
    #[error("Part headers exceeded maximum size of {}.", Size(*.0))]
    PartHeadersTooLarge(usize),
    #[error("The {0} header must be sent only once.")]
    RepeatedHeader(&'static str),
    #[error("Non-ASCII character in the request target.")]
    NonAsciiTarget,
    #[error("Invalid percent escape in the {0}.")]
    InvalidEscape(TextPart),
    #[error("Invalid UTF-8 in the {0}.")]
    InvalidUtf8(TextPart),
    #[error("Unsupported Media Type. Expected {0}.")]
    UnsupportedMediaType(Expected),
}

impl InputError {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::FieldTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            #[cfg(feature = "multipart")]
            Self::FileTooLarge(_) | Self::FilesTooLarge(_) | Self::PartHeadersTooLarge(_) => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::UnsupportedMediaType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            _ => StatusCode::BAD_REQUEST,
        }
    }

    pub(crate) fn encoding(error: EncodingError, part: TextPart) -> Self {
        match error {
            EncodingError::InvalidEscape => Self::InvalidEscape(part),
            EncodingError::InvalidUtf8 => Self::InvalidUtf8(part),
        }
    }
}

// where text that has to be UTF-8 once decoded was found
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextPart {
    Path,
    Query,
    Form,
}

impl fmt::Display for TextPart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Path => "path",
            Self::Query => "query string",
            Self::Form => "form",
        })
    }
}

// the media types a route reads its body from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expected {
    Json,
    Form,
}

impl fmt::Display for Expected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Json => "application/json",
            #[cfg(feature = "multipart")]
            Self::Form => "application/x-www-form-urlencoded or multipart/form-data",
            #[cfg(not(feature = "multipart"))]
            Self::Form => "application/x-www-form-urlencoded",
        })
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
        #[cfg(feature = "multipart")]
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
            InputError::FieldTooLarge(1500).to_string(),
            "Part exceeded maximum size of 1500 bytes."
        );
        assert_eq!(
            InputError::FieldTooLarge(0).to_string(),
            "Part exceeded maximum size of 0 bytes."
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::FileTooLarge(1500).to_string(),
            "File exceeded maximum size of 1500 bytes."
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::FilesTooLarge(1024 * 1024).to_string(),
            "Files exceeded maximum size in memory of 1024KB."
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::PartHeadersTooLarge(16 * 1024).to_string(),
            "Part headers exceeded maximum size of 16KB."
        );
    }

    #[test]
    fn answers_413_past_a_size_and_400_otherwise() {
        assert_eq!(
            InputError::FieldTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::FileTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::FilesTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        #[cfg(feature = "multipart")]
        assert_eq!(
            InputError::PartHeadersTooLarge(1).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        for error in [
            #[cfg(feature = "multipart")]
            InputError::MissingBoundary,
            #[cfg(feature = "multipart")]
            InputError::InvalidMultipart,
            #[cfg(feature = "multipart")]
            InputError::MissingName,
            InputError::TooManyQueryParameters(1),
            InputError::TooManyFields(1),
            #[cfg(feature = "multipart")]
            InputError::TooManyFiles(1),
            InputError::RepeatedHeader("Cookie"),
            InputError::NonAsciiTarget,
            InputError::InvalidEscape(TextPart::Path),
            InputError::InvalidUtf8(TextPart::Form),
        ] {
            assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{error}");
        }
    }

    #[test]
    fn answers_415_naming_the_media_types_a_route_reads() {
        let json = InputError::UnsupportedMediaType(Expected::Json);
        let form = InputError::UnsupportedMediaType(Expected::Form);

        assert_eq!(json.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            json.to_string(),
            "Unsupported Media Type. Expected application/json."
        );
        assert_eq!(
            form.to_string(),
            if cfg!(feature = "multipart") {
                "Unsupported Media Type. Expected application/x-www-form-urlencoded or multipart/form-data."
            } else {
                "Unsupported Media Type. Expected application/x-www-form-urlencoded."
            }
        );
    }

    #[test]
    fn says_what_could_not_be_decoded_and_where() {
        assert_eq!(
            InputError::encoding(EncodingError::InvalidEscape, TextPart::Query).to_string(),
            "Invalid percent escape in the query string."
        );
        assert_eq!(
            InputError::encoding(EncodingError::InvalidUtf8, TextPart::Path).to_string(),
            "Invalid UTF-8 in the path."
        );
        assert_eq!(
            InputError::InvalidUtf8(TextPart::Form).to_string(),
            "Invalid UTF-8 in the form."
        );
    }
}
