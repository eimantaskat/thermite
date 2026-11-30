use std::borrow::Cow;

// why percent-encoded text could not be decoded
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodingError {
    // a `%` not followed by two hex digits
    InvalidEscape,
    InvalidUtf8,
}

// stricter than Python's urllib.parse.unquote, which keeps a bad escape as it is and turns bad UTF-8 into U+FFFD
pub(crate) fn percent_decode(text: &str) -> Result<Cow<'_, str>, EncodingError> {
    if !text.contains('%') {
        return Ok(Cow::Borrowed(text));
    }
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte != b'%' {
            decoded.push(byte);
            rest = tail;
            continue;
        }
        let [high, low, after @ ..] = tail else {
            return Err(EncodingError::InvalidEscape);
        };
        let (Some(high), Some(low)) = (hex_value(*high), hex_value(*low)) else {
            return Err(EncodingError::InvalidEscape);
        };
        decoded.push((high << 4) | low);
        rest = after;
    }
    String::from_utf8(decoded)
        .map(Cow::Owned)
        .map_err(|_| EncodingError::InvalidUtf8)
}

// Python's urllib.parse.quote: UTF-8 bytes other than letters, digits, `_.-~` and `safe` become %XX
pub(crate) fn percent_encode<'text>(text: &'text str, safe: &str) -> Cow<'text, str> {
    // as quote does, a non-ASCII `safe` character is ignored, since keeping one of its bytes would split it
    let kept = |byte: u8| {
        byte.is_ascii_alphanumeric()
            || b"_.-~".contains(&byte)
            || (byte.is_ascii() && safe.as_bytes().contains(&byte))
    };
    if text.bytes().all(kept) {
        return Cow::Borrowed(text);
    }
    let mut encoded = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if kept(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX_DIGITS[usize::from(byte & 0x0F)]));
        }
    }
    Cow::Owned(encoded)
}

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

fn hex_value(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

#[cfg(test)]
pub(crate) fn encode_every_byte(text: &str) -> String {
    use std::fmt::Write;

    text.bytes().fold(String::new(), |mut encoded, byte| {
        let _ = write!(encoded, "%{byte:02X}");
        encoded
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn encodes_like_python_quote_keeping_the_safe_characters() {
        assert_eq!(percent_encode("a-b_c.d~e", ""), "a-b_c.d~e");
        assert_eq!(percent_encode("/a path?x=1", "/"), "/a%20path%3Fx%3D1");
        assert_eq!(percent_encode("café 100%", "%"), "caf%C3%A9%20100%");
    }

    #[test]
    fn ignores_a_safe_character_beyond_ascii_as_python_quote_does() {
        assert_eq!(percent_encode("café", "é"), "caf%C3%A9");
    }

    #[test]
    fn refuses_a_percent_sign_without_two_hex_digits() {
        for text in ["100%", "%4", "%zz", "%+1", "%4g", "a%%20", "%\u{e9}9"] {
            assert_eq!(
                percent_decode(text),
                Err(EncodingError::InvalidEscape),
                "{text}"
            );
        }
    }

    #[test]
    fn refuses_escapes_that_decode_to_invalid_utf8() {
        for text in ["%FF", "%C3", "caf%C3%28", "%ED%A0%80"] {
            assert_eq!(
                percent_decode(text),
                Err(EncodingError::InvalidUtf8),
                "{text}"
            );
        }
    }

    #[test]
    fn decodes_escapes_in_either_case() {
        assert_eq!(
            percent_decode("caf%c3%a9%2F%2f"),
            Ok(Cow::Borrowed("café//"))
        );
    }

    proptest! {
        #[test]
        fn decoding_reverses_encoding_with_nothing_safe(text in any::<String>()) {
            let encoded = percent_encode(&text, "");
            prop_assert_eq!(percent_decode(&encoded), Ok(Cow::Borrowed(text.as_str())));
        }

        #[test]
        fn decoding_reverses_percent_encoding(text in any::<String>()) {
            let encoded = encode_every_byte(&text);
            prop_assert_eq!(percent_decode(&encoded), Ok(Cow::Borrowed(text.as_str())));
        }

        #[test]
        fn text_without_escapes_is_borrowed_unchanged(text in "[^%]*") {
            prop_assert!(matches!(percent_decode(&text), Ok(Cow::Borrowed(borrowed)) if borrowed == text));
        }

        #[test]
        fn a_percent_sign_without_two_hex_digits_is_refused(
            before in "[^%]*",
            after in "([^0-9A-Fa-f%].?|[0-9A-Fa-f][^0-9A-Fa-f%])?",
        ) {
            let text = format!("{before}%{after}");
            prop_assert_eq!(percent_decode(&text), Err(EncodingError::InvalidEscape));
        }
    }
}
