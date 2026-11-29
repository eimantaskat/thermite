// the uuid crate's formats and reasons, which pydantic reads UUIDs with
const GROUP_STARTS: [usize; 5] = [0, 9, 14, 19, 24];
const GROUP_LENGTHS: [usize; 5] = [8, 4, 4, 4, 12];
const URN_PREFIX: &str = "urn:uuid:";

// returns the UUID hyphenated in lowercase, or why it is not one
pub(super) fn parse(text: &str) -> Result<String, String> {
    // the uuid crate, which serde reads a `Uuid` with, takes the prefix in any case
    let prefix = text.get(..URN_PREFIX.len());
    let (body, offset, simple) = if let Some(body) = prefix
        .filter(|prefix| prefix.eq_ignore_ascii_case(URN_PREFIX))
        .and_then(|_| text.get(URN_PREFIX.len()..))
    {
        (body, URN_PREFIX.len(), false)
    } else if let Some(body) = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    {
        (body, 1, false)
    } else {
        (text, 0, true)
    };
    let is_hyphen = |index: usize| GROUP_STARTS[1..].contains(&(index + 1));
    let hyphenated = body.len() == 36
        && body.bytes().enumerate().all(|(index, byte)| {
            if is_hyphen(index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        });
    if hyphenated {
        return Ok(body.to_ascii_lowercase());
    }
    if simple && body.len() == 32 && body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let hex = body.to_ascii_lowercase();
        return Ok(format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        ));
    }
    Err(reason(body, offset, simple))
}

fn reason(body: &str, offset: usize, simple: bool) -> String {
    let mut hyphens = Vec::new();
    for (index, character) in body.char_indices() {
        if character == '-' {
            hyphens.push(index);
        } else if !character.is_ascii_hexdigit() {
            return format!(
                "invalid character: expected an optional prefix of `urn:uuid:` followed by \
                 [0-9a-fA-F-], found `{character}` at {}",
                index + offset + 1
            );
        }
    }
    if hyphens.is_empty() && simple {
        return format!(
            "invalid length: expected length 32 for simple format, found {}",
            body.len()
        );
    }
    if hyphens.len() != 4 {
        return format!(
            "invalid group count: expected 5, found {}",
            hyphens.len() + 1
        );
    }
    let group = (0..4)
        .find(|&group| hyphens[group] != GROUP_STARTS[group + 1] - 1)
        .unwrap_or(4);
    let end = hyphens.get(group).copied().unwrap_or(body.len());
    format!(
        "invalid group length in group {group}: expected {}, found {}",
        GROUP_LENGTHS[group],
        end.saturating_sub(GROUP_STARTS[group])
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const HYPHENATED: &str = "a8098c1a-f86e-11da-bd1a-00112444be1e";

    #[test]
    fn reads_every_form_pydantic_reads() {
        for text in [
            HYPHENATED,
            "A8098C1A-F86E-11DA-BD1A-00112444BE1E",
            "a8098c1af86e11dabd1a00112444be1e",
            "{a8098c1a-f86e-11da-bd1a-00112444be1e}",
            "urn:uuid:a8098c1a-f86e-11da-bd1a-00112444be1e",
            "URN:UUID:a8098c1a-f86e-11da-bd1a-00112444be1e",
            "Urn:Uuid:A8098C1A-F86E-11DA-BD1A-00112444BE1E",
        ] {
            assert_eq!(parse(text).as_deref(), Ok(HYPHENATED), "{text}");
        }
    }

    #[test]
    fn refuses_text_with_the_reasons_of_the_uuid_crate() {
        let cases = [
            (
                "a8098c1a-f86e-11da-bd1a-00112444be1x",
                "invalid character: expected an optional prefix of `urn:uuid:` followed by \
                 [0-9a-fA-F-], found `x` at 36",
            ),
            (
                "{a8098c1a-f86e-11da-bd1a-00112444be1}x",
                "invalid character: expected an optional prefix of `urn:uuid:` followed by \
                 [0-9a-fA-F-], found `{` at 1",
            ),
            (
                "a8098c1af86e",
                "invalid length: expected length 32 for simple format, found 12",
            ),
            ("a8098c1a-f86e", "invalid group count: expected 5, found 2"),
            (
                "{a8098c1af86e11dabd1a00112444be1e}",
                "invalid group count: expected 5, found 1",
            ),
            (
                "a8098c1-af86e-11da-bd1a-00112444be1e",
                "invalid group length in group 0: expected 8, found 7",
            ),
            (
                "a8098c1a-f86e-11da-bd1a-00112444be1",
                "invalid group length in group 4: expected 12, found 11",
            ),
            (
                "urn:uuid:a8098c1a-f86e-11da-bd1a00-112444be1e",
                "invalid group length in group 3: expected 4, found 6",
            ),
        ];

        for (text, reason) in cases {
            assert_eq!(parse(text), Err(reason.to_owned()), "{text}");
        }
    }

    proptest! {
        #[test]
        fn any_32_hex_digits_read_the_same_with_or_without_hyphens(hex in "[0-9a-fA-F]{32}") {
            let hyphenated = format!(
                "{}-{}-{}-{}-{}",
                &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]
            );

            prop_assert_eq!(parse(&hex), parse(&hyphenated));
            prop_assert_eq!(parse(&hex), Ok(hyphenated.to_ascii_lowercase()));
        }

        #[test]
        fn parsing_any_text_returns_without_panicking(text in ".{0,48}") {
            let _ = parse(&text);
        }
    }
}
