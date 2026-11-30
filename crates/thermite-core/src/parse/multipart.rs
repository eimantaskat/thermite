use std::convert::Infallible;

use bytes::Bytes;
use futures_util::FutureExt;
use http::header::CONTENT_TYPE;

use super::decode_latin1;
use super::error::{InputError, TextPart};
use super::limits::InputLimits;
use crate::upload::UploadedFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PartValue {
    Text(String),
    File(UploadedFile),
}

// the body is already read, so the parser never waits and is driven without a runtime
pub(crate) fn parse_multipart(
    body: &Bytes,
    boundary: &str,
    limits: &InputLimits,
) -> Result<Vec<(String, PartValue)>, InputError> {
    // like Starlette, an empty body is an empty form
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let stream = futures_util::stream::iter([Ok::<_, Infallible>(body.clone())]);
    let mut multipart = multer::Multipart::new(stream, boundary);
    let mut parts = Vec::new();
    let (mut files, mut fields) = (0, 0);
    while let Some(field) = ready(multipart.next_field())? {
        let name = field.name().ok_or(InputError::MissingName)?.to_owned();
        let filename = field.file_name().map(str::to_owned);
        let headers = filename.as_ref().map(|_| field.headers().clone());
        if filename.is_some() {
            files += 1;
            if files > limits.file_limit() {
                return Err(InputError::TooManyFiles(limits.file_limit()));
            }
        } else {
            fields += 1;
            if fields > limits.form_field_limit() {
                return Err(InputError::TooManyFields(limits.form_field_limit()));
            }
        }
        let content = ready(field.bytes())?;
        let value = match filename.zip(headers) {
            Some(_) if content.len() > limits.file_size_limit() => {
                return Err(InputError::FileTooLarge(limits.file_size_limit()));
            }
            Some((filename, headers)) => {
                let content_type = headers
                    .get(CONTENT_TYPE)
                    .map(|value| decode_latin1(value.as_bytes()).into_owned());
                PartValue::File(UploadedFile::new(filename, content_type, headers, content))
            }
            None if content.len() > limits.field_size_limit() => {
                return Err(InputError::FieldTooLarge(limits.field_size_limit()));
            }
            None => PartValue::Text(
                String::from_utf8(content.into())
                    .map_err(|_| InputError::InvalidUtf8(TextPart::Form))?,
            ),
        };
        parts.push((name, value));
    }
    Ok(parts)
}

fn ready<T>(future: impl Future<Output = multer::Result<T>>) -> Result<T, InputError> {
    match future.now_or_never() {
        Some(Ok(value)) => Ok(value),
        Some(Err(error)) => {
            // the client gets Starlette's message, the log what multer found
            tracing::debug!(%error, "invalid multipart body");
            Err(InputError::InvalidMultipart)
        }
        // multer waits only on the stream, which holds the whole body and then ends
        None => Err(InputError::InvalidMultipart),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const BOUNDARY: &str = "XyZ";

    fn body(parts: &[(&[&str], &[u8])]) -> Bytes {
        let mut body = Vec::new();
        for (headers, content) in parts {
            body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
            for header in *headers {
                body.extend_from_slice(format!("{header}\r\n").as_bytes());
            }
            body.extend_from_slice(b"\r\n");
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        Bytes::from(body)
    }

    fn text(name: &str) -> String {
        format!("Content-Disposition: form-data; name=\"{name}\"")
    }

    fn file(name: &str, filename: &str) -> String {
        format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"")
    }

    fn as_file(value: &PartValue) -> Option<&UploadedFile> {
        match value {
            PartValue::File(file) => Some(file),
            PartValue::Text(_) => None,
        }
    }

    fn parse(parts: &[(&[&str], &[u8])]) -> Result<Vec<(String, PartValue)>, InputError> {
        parse_with(parts, &InputLimits::default())
    }

    fn parse_with(
        parts: &[(&[&str], &[u8])],
        limits: &InputLimits,
    ) -> Result<Vec<(String, PartValue)>, InputError> {
        parse_multipart(&body(parts), BOUNDARY, limits)
    }

    #[test]
    fn reads_text_fields_and_files_in_order() {
        let (title, upload) = (text("title"), file("file", "a.txt"));
        let parts = parse(&[
            (&[&title], b"hello"),
            (
                &[&upload, "Content-Type: text/plain", "X-Custom: 1"],
                b"line\r\nmore",
            ),
        ])
        .unwrap();

        assert_eq!(
            parts[0],
            ("title".to_owned(), PartValue::Text("hello".to_owned()))
        );
        assert_eq!(parts[1].0, "file");
        let file = as_file(&parts[1].1).unwrap();
        assert_eq!(file.filename(), "a.txt");
        assert_eq!(file.content_type(), Some("text/plain"));
        assert_eq!(file.headers()["x-custom"], "1");
        assert_eq!(file.content().as_ref(), b"line\r\nmore");
    }

    #[test]
    fn a_file_without_a_content_type_has_none() {
        let upload = file("file", "a.bin");
        let parts = parse(&[(&[&upload], b"x")]).unwrap();
        assert_eq!(as_file(&parts[0].1).unwrap().content_type(), None);
    }

    #[test]
    fn reads_text_as_utf8_and_refuses_text_that_is_not() {
        let name = text("name");
        let parts = parse(&[(&[&name], "žė".as_bytes())]).unwrap();
        assert_eq!(parts[0].1, PartValue::Text("žė".to_owned()));
        assert_eq!(
            parse(&[(&[&name], "a".as_bytes()), (&[&name], b"\xff\xfe")]),
            Err(InputError::InvalidUtf8(TextPart::Form))
        );
    }

    #[test]
    fn keeps_a_file_that_is_not_utf8_as_it_was_sent() {
        let upload = file("file", "a.bin");
        let parts = parse(&[(&[&upload], b"\xff\xfe")]).unwrap();
        assert_eq!(
            as_file(&parts[0].1).unwrap().content().as_ref(),
            b"\xff\xfe"
        );
    }

    #[test]
    fn an_empty_body_is_an_empty_form() {
        assert_eq!(
            parse_multipart(&Bytes::new(), BOUNDARY, &InputLimits::default()),
            Ok(Vec::new())
        );
    }

    #[test]
    fn refuses_a_part_without_a_name() {
        for headers in [&["X-A: 1"][..], &["Content-Disposition: form-data"][..]] {
            assert_eq!(parse(&[(headers, b"v")]), Err(InputError::MissingName));
        }
    }

    #[test]
    fn refuses_a_body_that_is_not_multipart() {
        let name = text("name");
        let truncated = body(&[(&[&name], b"n")]).slice(..20);
        for body in [Bytes::from_static(b"garbage"), truncated] {
            assert_eq!(
                parse_multipart(&body, BOUNDARY, &InputLimits::default()),
                Err(InputError::InvalidMultipart),
                "{body:?}"
            );
        }
    }

    #[test]
    fn allows_as_many_files_and_fields_as_starlette_by_default() {
        let (name, upload) = (text("name"), file("file", "a"));
        let (name, upload) = ([name.as_str()], [upload.as_str()]);
        let mut parts: Vec<(&[&str], &[u8])> = vec![(&name, b"n"); 1000];
        parts.extend(vec![(&upload[..], &b""[..]); 1000]);
        assert_eq!(parse(&parts).unwrap().len(), 2000);

        parts.push((&name, b"n"));
        assert_eq!(parse(&parts), Err(InputError::TooManyFields(1000)));
        parts.pop();
        parts.push((&upload, b""));
        assert_eq!(parse(&parts), Err(InputError::TooManyFiles(1000)));
    }

    #[test]
    fn counts_fields_and_files_apart_up_to_their_limits() {
        let limits = InputLimits::default()
            .with_form_field_limit(2)
            .with_file_limit(1);
        let (name, upload) = (text("name"), file("file", "a"));
        let (name, upload) = ([name.as_str()], [upload.as_str()]);
        let mut parts: Vec<(&[&str], &[u8])> = vec![(&name, b"n"), (&upload, b""), (&name, b"n")];
        assert_eq!(parse_with(&parts, &limits).unwrap().len(), 3);

        parts.push((&name, b"n"));
        assert_eq!(
            parse_with(&parts, &limits),
            Err(InputError::TooManyFields(2))
        );
        parts.pop();
        parts.push((&upload, b""));
        assert_eq!(
            parse_with(&parts, &limits),
            Err(InputError::TooManyFiles(1))
        );
    }

    #[test]
    fn a_limit_of_zero_refuses_the_first_field_or_file() {
        let limits = InputLimits::default()
            .with_form_field_limit(0)
            .with_file_limit(0);
        let (name, upload) = (text("name"), file("file", "a"));
        assert_eq!(
            parse_with(&[(&[&name], b"")], &limits),
            Err(InputError::TooManyFields(0))
        );
        assert_eq!(
            parse_with(&[(&[&upload], b"")], &limits),
            Err(InputError::TooManyFiles(0))
        );
        assert_eq!(
            parse_multipart(&Bytes::new(), BOUNDARY, &limits),
            Ok(Vec::new())
        );
    }

    #[test]
    fn limits_a_text_field_and_a_file_to_a_mebibyte_by_default() {
        let (name, upload) = (text("name"), file("file", "a"));
        let largest = vec![b'a'; 1024 * 1024];
        let larger = vec![b'a'; 1024 * 1024 + 1];
        assert!(parse(&[(&[&name], &largest), (&[&upload], &largest)]).is_ok());
        assert_eq!(
            parse(&[(&[&name], &larger)]),
            Err(InputError::FieldTooLarge(1024 * 1024))
        );
        assert_eq!(
            parse(&[(&[&upload], &larger)]),
            Err(InputError::FileTooLarge(1024 * 1024))
        );
    }

    #[test]
    fn limits_text_fields_and_files_each_to_their_own_size() {
        let limits = InputLimits::default()
            .with_field_size_limit(3)
            .with_file_size_limit(5);
        let (name, upload) = (text("name"), file("file", "a"));
        assert!(parse_with(&[(&[&name], b"abc"), (&[&upload], b"abcde")], &limits).is_ok());
        assert_eq!(
            parse_with(&[(&[&name], b"abcd")], &limits),
            Err(InputError::FieldTooLarge(3))
        );
        assert_eq!(
            parse_with(&[(&[&upload], b"abcdef")], &limits),
            Err(InputError::FileTooLarge(5))
        );
    }

    proptest! {
        #[test]
        fn reads_back_any_text_it_was_sent(values in proptest::collection::vec("[^\r]{0,40}", 0..8)) {
            let name = text("name");
            let headers = [name.as_str()];
            let parts: Vec<(&[&str], &[u8])> =
                values.iter().map(|value| (&headers[..], value.as_bytes())).collect();
            let read: Vec<PartValue> = parse(&parts).unwrap().into_iter().map(|(_, value)| value).collect();

            prop_assert_eq!(read, values.into_iter().map(PartValue::Text).collect::<Vec<_>>());
        }

        #[test]
        fn never_panics_on_any_body(body in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = parse_multipart(&Bytes::from(body), BOUNDARY, &InputLimits::default());
        }
    }
}
