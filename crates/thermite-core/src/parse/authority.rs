use http::uri::Authority;

// a host and an optional port that fits in 16 bits, with no user info, as Starlette's parse_host_header asks
pub(crate) fn parse_authority(text: &str) -> Option<Authority> {
    if text.contains('@') {
        return None;
    }
    let authority: Authority = text.parse().ok()?;
    if authority.host().is_empty() {
        return None;
    }
    // http keeps a port it can't read, or one past 65535, as none, so what follows the host is checked here
    let port = text.get(authority.host().len()..).unwrap_or_default();
    let valid_port = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty()
                && digits.bytes().all(|byte| byte.is_ascii_digit())
                && authority.port_u16().is_some()
        });
    valid_port.then_some(authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_host_with_an_optional_numeric_port() {
        let read = |text| parse_authority(text).map(|authority| authority.to_string());

        assert_eq!(read("example.com").as_deref(), Some("example.com"));
        assert_eq!(
            read("example.com:8000").as_deref(),
            Some("example.com:8000")
        );
        assert_eq!(read("[::1]:8000").as_deref(), Some("[::1]:8000"));
        assert_eq!(
            read("example.com:65535").as_deref(),
            Some("example.com:65535")
        );
        for refused in [
            "user@example.com",
            "example.com:",
            "example.com:http",
            "example.com:65536",
            "example.com:99999",
            ":80",
            "a b",
            "",
        ] {
            assert_eq!(read(refused), None, "{refused}");
        }
    }
}
