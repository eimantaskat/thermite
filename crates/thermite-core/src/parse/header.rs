use std::borrow::Cow;

use http::HeaderMap;
use http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST};

use super::InputError;

// Starlette decodes header values as latin-1, so every byte is one character and nothing fails
pub(crate) fn decode_latin1(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) if text.is_ascii() => Cow::Borrowed(text),
        _ => Cow::Owned(bytes.iter().map(|&byte| char::from(byte)).collect()),
    }
}

// HTTP/1.1 sends each of these once, so a second one is refused rather than one picked
pub(crate) fn check_single_headers(headers: &HeaderMap) -> Result<(), InputError> {
    for (name, shown) in [
        (COOKIE, "Cookie"),
        (AUTHORIZATION, "Authorization"),
        (CONTENT_TYPE, "Content-Type"),
        (HOST, "Host"),
    ] {
        if headers.get_all(name).iter().nth(1).is_some() {
            return Err(InputError::RepeatedHeader(shown));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;
    use proptest::prelude::*;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn refuses_a_second_cookie_authorization_or_content_type_header() {
        assert_eq!(
            check_single_headers(&headers(&[("cookie", "a=1"), ("cookie", "b=2")])),
            Err(InputError::RepeatedHeader("Cookie"))
        );
        assert_eq!(
            check_single_headers(&headers(&[
                ("authorization", "Bearer a"),
                ("authorization", "")
            ])),
            Err(InputError::RepeatedHeader("Authorization"))
        );
        assert_eq!(
            check_single_headers(&headers(&[
                ("content-type", "application/json"),
                ("content-type", "application/json")
            ])),
            Err(InputError::RepeatedHeader("Content-Type"))
        );
    }

    #[test]
    fn refuses_a_second_host_header() {
        assert_eq!(
            check_single_headers(&headers(&[("host", "example.com"), ("host", "evil.com")])),
            Err(InputError::RepeatedHeader("Host"))
        );
    }

    #[test]
    fn passes_each_sent_once_and_other_headers_repeated() {
        let once = headers(&[
            ("cookie", "a=1; a=2"),
            ("authorization", "Bearer a"),
            ("content-type", "application/json"),
            ("accept", "text/html"),
            ("accept", "application/json"),
        ]);

        assert_eq!(check_single_headers(&once), Ok(()));
        assert_eq!(check_single_headers(&HeaderMap::new()), Ok(()));
    }

    #[test]
    fn borrows_ascii_and_maps_other_bytes_to_their_code_points() {
        assert!(matches!(
            decode_latin1(b"Bearer x"),
            Cow::Borrowed("Bearer x")
        ));
        assert_eq!(decode_latin1(b"caf\xe9"), "café");
        assert_eq!(decode_latin1("café".as_bytes()), "cafÃ©");
    }

    proptest! {
        #[test]
        fn keeps_one_character_per_byte(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let decoded: Vec<u32> = decode_latin1(&bytes).chars().map(u32::from).collect();

            prop_assert_eq!(decoded, bytes.into_iter().map(u32::from).collect::<Vec<_>>());
        }
    }
}
