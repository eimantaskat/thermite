use serde_json::Value;

use super::{OpenApiError, UrlProblem};

// shared by every docs page: nothing from another origin, no plugin, no <base> moving the links
const BASE: &str = "default-src 'self'; object-src 'none'; base-uri 'none'";

/// ReDoc's policy: its styled-components add empty `<style>` elements they fill through the
/// CSSOM, and its bundle adds one `<style>` of scrollbar CSS, so those two contents are allowed
/// by hash; its search runs in a worker started from a `blob:` URL the bundle makes itself.
/// `scripts/update-docs-assets.sh --check` fails when a hash no longer matches the bundle.
pub(super) const REDOC: &str = "default-src 'self'; img-src 'self' data:; object-src 'none'; \
    base-uri 'none'; style-src 'self' 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=' \
    'sha256-QMIg+bpjm3JdElJ388KYke01izlUW0UoNOeKjpMxdgc='; worker-src 'self' blob:";

/// The policy of the page Swagger UI's OAuth2 login returns to, which only runs its script.
pub(super) const OAUTH2_REDIRECT: &str = BASE;

/// Swagger UI's policy: its stylesheet draws icons as `data:` images, and "Try it out" and the
/// OAuth2 login may reach the origins the document itself names.
pub(super) fn swagger_ui(connect_origins: &[String]) -> String {
    let mut connect = String::from("'self'");
    for origin in connect_origins {
        connect.push(' ');
        connect.push_str(origin);
    }
    format!("{BASE}; img-src 'self' data:; connect-src {connect}")
}

// a server URL may hold `{variable}` templates; the other URLs are used as written
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Server,
    SecurityScheme,
}

/// The origins of the absolute URLs the document names for requests from the browser: its
/// servers, the token and refresh URLs of its OAuth2 flows, and its OpenID Connect URLs.
///
/// A relative URL is covered by `'self'`, and a server whose host is templated is left out.
/// Any other absolute URL without a plain `http` or `https` origin is an error.
pub(super) fn declared_origins(document: &Value) -> Result<Vec<String>, OpenApiError> {
    let servers = document
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|server| server.get("url"))
        .map(|url| (url, Source::Server));
    let schemes = document
        .pointer("/components/securitySchemes")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|schemes| schemes.values());
    let open_id = schemes
        .clone()
        .filter_map(|scheme| scheme.get("openIdConnectUrl"));
    let flows = schemes
        .filter_map(|scheme| scheme.get("flows").and_then(Value::as_object))
        .flat_map(|flows| flows.values())
        .flat_map(|flow| ["tokenUrl", "refreshUrl"].map(|key| flow.get(key)))
        .flatten();
    let scheme_urls = open_id
        .chain(flows)
        .map(|url| (url, Source::SecurityScheme));
    let mut origins: Vec<String> = Vec::new();
    for (url, source) in servers.chain(scheme_urls) {
        let Some(url) = url.as_str() else { continue };
        let origin = origin(url, source).map_err(|problem| OpenApiError::UnreachableUrl {
            url: url.to_owned(),
            problem,
        })?;
        if let Some(origin) = origin
            && !origins.contains(&origin)
        {
            origins.push(origin);
        }
    }
    Ok(origins)
}

// `scheme://host[:port]` of an absolute URL, or `None` for a relative one or a templated server
fn origin(url: &str, source: Source) -> Result<Option<String>, UrlProblem> {
    if url.starts_with("//") {
        return Err(UrlProblem::MissingScheme);
    }
    let Some((scheme, rest)) = url.split_once(':') else {
        return Ok(None);
    };
    if !is_scheme(scheme) {
        return Ok(None);
    }
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(UrlProblem::Scheme);
    }
    let authority = rest
        .strip_prefix("//")
        .ok_or(UrlProblem::MissingHost)?
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if source == Source::Server && authority.contains('{') {
        return Ok(None);
    }
    check_authority(authority)?;
    Ok(Some(format!(
        "{scheme}://{}",
        authority.to_ascii_lowercase()
    )))
}

// RFC 3986: a letter, then letters, digits, `+`, `-` and `.`; a relative path's first segment has no `:`
fn is_scheme(text: &str) -> bool {
    text.starts_with(|character: char| character.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
}

// only a plain host and port goes into the policy, where anything else could end the source early
fn check_authority(authority: &str) -> Result<(), UrlProblem> {
    if authority.contains('@') {
        return Err(UrlProblem::UserInfo);
    }
    if authority.contains('%') {
        return Err(UrlProblem::PercentEncoded);
    }
    if !authority.is_ascii() {
        return Err(UrlProblem::NonAsciiHost);
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (address, after) = bracketed.split_once(']').ok_or(UrlProblem::InvalidHost)?;
            let port = match after {
                "" => None,
                _ => Some(after.strip_prefix(':').ok_or(UrlProblem::InvalidHost)?),
            };
            let ip_v6 = address
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || b":.".contains(&byte));
            if !ip_v6 || address.is_empty() {
                return Err(UrlProblem::InvalidHost);
            }
            (address, port)
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    if host.is_empty() {
        return Err(UrlProblem::MissingHost);
    }
    let plain = host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-.:".contains(&byte));
    if !plain {
        return Err(UrlProblem::InvalidHost);
    }
    let number =
        |port: &str| port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok();
    if port.is_some_and(|port| !number(port)) {
        return Err(UrlProblem::InvalidPort);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn takes_the_origin_of_http_and_https_urls() {
        for (url, expected) in [
            (
                "https://API.example.com:8443/v1?x#y",
                "https://api.example.com:8443",
            ),
            ("HTTP://[::1]:8000", "http://[::1]:8000"),
            ("http://127.0.0.1", "http://127.0.0.1"),
            ("https://example.com:65535", "https://example.com:65535"),
        ] {
            assert_eq!(
                origin(url, Source::SecurityScheme),
                Ok(Some(expected.to_owned())),
                "{url}"
            );
        }
    }

    #[test]
    fn leaves_relative_urls_to_self() {
        for url in [
            "/api",
            "token",
            "",
            "./a:b",
            "{base}/v1",
            "/v1?next=https://a",
        ] {
            assert_eq!(origin(url, Source::SecurityScheme), Ok(None), "{url}");
        }
    }

    #[test]
    fn leaves_out_a_server_whose_host_is_templated() {
        for url in ["https://{region}.example.com", "http://localhost:{port}/v1"] {
            assert_eq!(origin(url, Source::Server), Ok(None), "{url}");
            assert_eq!(
                origin(url, Source::SecurityScheme).map_err(|_| ()),
                Err(()),
                "{url}"
            );
        }
        assert_eq!(
            origin("https://api.example.com/{version}", Source::Server),
            Ok(Some("https://api.example.com".to_owned()))
        );
    }

    #[test]
    fn refuses_an_absolute_url_without_a_plain_origin() {
        for (url, problem) in [
            ("//example.com/token", UrlProblem::MissingScheme),
            ("ftp://example.com", UrlProblem::Scheme),
            ("javascript:alert(1)", UrlProblem::Scheme),
            ("https:example.com", UrlProblem::MissingHost),
            ("https://", UrlProblem::MissingHost),
            ("https://:443", UrlProblem::MissingHost),
            ("https://user@evil.example", UrlProblem::UserInfo),
            ("https://user:secret@evil.example", UrlProblem::UserInfo),
            ("https://ex%61mple.com", UrlProblem::PercentEncoded),
            ("https://bücher.example", UrlProblem::NonAsciiHost),
            ("https://a.example;script-src", UrlProblem::InvalidHost),
            ("https://a.example 'unsafe-inline'", UrlProblem::InvalidHost),
            ("https://[::1", UrlProblem::InvalidHost),
            ("https://[::1]x", UrlProblem::InvalidHost),
            ("https://[]", UrlProblem::InvalidHost),
            ("https://[::g]", UrlProblem::InvalidHost),
            ("https://example.com:", UrlProblem::InvalidPort),
            ("https://example.com:+80", UrlProblem::InvalidPort),
            ("https://example.com:65536", UrlProblem::InvalidPort),
            ("https://example.com:1:2", UrlProblem::InvalidPort),
        ] {
            assert_eq!(origin(url, Source::Server), Err(problem), "{url}");
        }
    }

    #[test]
    fn lists_each_declared_origin_once_in_order() {
        let document = json!({
            "servers": [
                { "url": "https://api.example.com/v1" },
                { "url": "/relative" },
                { "url": "https://{tenant}.example.com" }
            ],
            "components": { "securitySchemes": {
                "login": { "type": "oauth2", "flows": {
                    "password": { "tokenUrl": "token", "scopes": {} },
                    "authorizationCode": {
                        "authorizationUrl": "https://login.example.com/authorize",
                        "tokenUrl": "https://login.example.com/token",
                        "refreshUrl": "https://api.example.com/refresh",
                        "scopes": {}
                    }
                }},
                "oidc": { "type": "openIdConnect", "openIdConnectUrl": "https://id.example.com/.well-known/openid-configuration" }
            }}
        });

        assert_eq!(
            declared_origins(&document),
            Ok(vec![
                "https://api.example.com".to_owned(),
                "https://id.example.com".to_owned(),
                "https://login.example.com".to_owned()
            ])
        );
    }

    #[test]
    fn names_the_url_it_cannot_allow() {
        for (document, url, problem) in [
            (
                json!({ "servers": [{ "url": "https://user@api.example.com" }] }),
                "https://user@api.example.com",
                UrlProblem::UserInfo,
            ),
            (
                json!({ "components": { "securitySchemes": { "oidc": {
                    "type": "openIdConnect", "openIdConnectUrl": "https://bücher.example/.well-known"
                }}}}),
                "https://bücher.example/.well-known",
                UrlProblem::NonAsciiHost,
            ),
            (
                json!({ "components": { "securitySchemes": { "login": { "type": "oauth2", "flows": {
                    "password": { "tokenUrl": "https://login.example.com/token", "refreshUrl": "https://{x}.example.com", "scopes": {} }
                }}}}}),
                "https://{x}.example.com",
                UrlProblem::InvalidHost,
            ),
        ] {
            let error = declared_origins(&document).unwrap_err();

            assert_eq!(
                error,
                OpenApiError::UnreachableUrl {
                    url: url.to_owned(),
                    problem
                }
            );
            assert!(error.to_string().contains(url));
        }
    }

    #[test]
    fn says_how_to_fix_each_url_problem() {
        for (problem, advice) in [
            (UrlProblem::MissingScheme, "https://"),
            (UrlProblem::Scheme, "http and https"),
            (UrlProblem::MissingHost, "no host"),
            (UrlProblem::UserInfo, "user name"),
            (UrlProblem::PercentEncoded, "%"),
            (UrlProblem::NonAsciiHost, "punycode"),
            (UrlProblem::InvalidHost, "character"),
            (UrlProblem::InvalidPort, "65535"),
        ] {
            assert!(problem.to_string().contains(advice), "{problem:?}");
        }
    }

    #[test]
    fn redoc_allows_its_two_styles_and_blob_workers_only() {
        assert_eq!(
            REDOC,
            "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; style-src 'self' 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=' 'sha256-QMIg+bpjm3JdElJ388KYke01izlUW0UoNOeKjpMxdgc='; worker-src 'self' blob:"
        );
    }

    #[test]
    fn swagger_ui_connects_to_its_own_origin_and_the_declared_ones() {
        assert_eq!(
            swagger_ui(&[]),
            "default-src 'self'; object-src 'none'; base-uri 'none'; img-src 'self' data:; connect-src 'self'"
        );
        assert!(
            swagger_ui(&["https://api.example.com".to_owned()])
                .ends_with("connect-src 'self' https://api.example.com")
        );
    }
}
