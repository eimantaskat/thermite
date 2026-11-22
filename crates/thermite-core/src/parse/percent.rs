use std::borrow::Cow;

// lenient like Python's urllib.parse.unquote: bad escapes stay as they are, bad UTF-8 becomes U+FFFD
pub(crate) fn percent_decode(text: &str) -> Cow<'_, str> {
    if !text.contains('%') {
        return Cow::Borrowed(text);
    }
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%'
            && let [high, low, after @ ..] = tail
            && let (Some(high), Some(low)) = (hex_value(*high), hex_value(*low))
        {
            decoded.push((high << 4) | low);
            rest = after;
        } else {
            decoded.push(byte);
            rest = tail;
        }
    }
    Cow::Owned(String::from_utf8_lossy(&decoded).into_owned())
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
    fn keeps_malformed_escapes_as_they_are() {
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("%+1"), "%+1");
        assert_eq!(percent_decode("%FF"), "\u{FFFD}");
    }

    proptest! {
        #[test]
        fn decoding_reverses_encoding_with_nothing_safe(text in any::<String>()) {
            let encoded = percent_encode(&text, "");
            prop_assert_eq!(percent_decode(&encoded), text.as_str());
        }

        #[test]
        fn decoding_reverses_percent_encoding(text in any::<String>()) {
            let encoded = encode_every_byte(&text);
            prop_assert_eq!(percent_decode(&encoded), text);
        }

        #[test]
        fn text_without_escapes_is_borrowed_unchanged(text in "[^%]*") {
            prop_assert!(matches!(percent_decode(&text), Cow::Borrowed(borrowed) if borrowed == text));
        }
    }
}
