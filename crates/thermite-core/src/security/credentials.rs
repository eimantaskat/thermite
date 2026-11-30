use std::borrow::Cow;
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::header::{AUTHORIZATION, COOKIE};

use super::ApiKeyLocation;
use crate::handler::Request;
use crate::parse::{decode_latin1, parse_cookies, query_pairs, strip};

/// The username and password of HTTP basic authentication, like FastAPI's `HTTPBasicCredentials`.
///
/// Its `Debug` leaves the password out.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpBasicCredentials {
    /// The part before the first `:`.
    pub username: String,
    /// The part after the first `:`.
    pub password: String,
}

/// An `Authorization` header split into its scheme and credentials, like FastAPI's `HTTPAuthorizationCredentials`.
///
/// Its `Debug` leaves the credentials out.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpAuthorizationCredentials {
    /// The scheme as sent, such as `bearer`.
    pub scheme: String,
    /// What follows the scheme, such as the token.
    pub credentials: String,
}

// kept out of logs, unlike in FastAPI's models
impl fmt::Debug for HttpBasicCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpBasicCredentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for HttpAuthorizationCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpAuthorizationCredentials")
            .field("scheme", &self.scheme)
            .finish_non_exhaustive()
    }
}

/// Credentials a security scheme refuses even when it is optional, as FastAPI refuses basic credentials that do not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidCredentials {
    /// Basic credentials that are not `username:password` in ASCII, encoded as base64, or a
    /// query holding an API key that has an invalid percent escape or invalid UTF-8.
    #[error("the credentials cannot be decoded")]
    Undecodable,
    /// Credentials sent more than once: an API key repeated, or a second `Authorization` or `Cookie` header.
    #[error("the credentials are sent more than once")]
    Repeated,
}

/// The API key read from `location` under `name`; as in FastAPI, an empty value is no key.
///
/// # Errors
///
/// Returns [`InvalidCredentials::Repeated`] when the name is in the query twice, the header
/// comes twice, or the cookie is set twice or there is a second `Cookie` header, even when
/// one of the values is empty. Returns [`InvalidCredentials::Undecodable`] when the key is in
/// the query and a name or value there has an invalid percent escape or invalid UTF-8; the
/// router answers such a query with 400 before a route reads its key.
pub fn read_api_key(
    request: &Request,
    location: ApiKeyLocation,
    name: &str,
) -> Result<Option<String>, InvalidCredentials> {
    let key = match location {
        ApiKeyLocation::Query => query_key(request.uri().query().unwrap_or(""), name)?,
        ApiKeyLocation::Header => at_most_one(
            request
                .headers()
                .get_all(name)
                .iter()
                .map(|value| decode_latin1(value.as_bytes()).into_owned()),
        )?,
        ApiKeyLocation::Cookie => match at_most_one(request.headers().get_all(COOKIE).iter())? {
            Some(header) => at_most_one(
                parse_cookies(&decode_latin1(header.as_bytes()))
                    .into_iter()
                    .filter(|(found, _)| *found == name)
                    .map(|(_, value)| value.into_owned()),
            )?,
            None => None,
        },
    };
    Ok(key.filter(|key| !key.is_empty()))
}

/// The whole `Authorization` header, as FastAPI's `OpenIdConnect` reads it, or `None` without one or with an empty one.
///
/// # Errors
///
/// Returns [`InvalidCredentials::Repeated`] for a second `Authorization` header.
pub fn read_authorization(request: &Request) -> Result<Option<String>, InvalidCredentials> {
    Ok(authorization(request)?.map(Cow::into_owned))
}

/// The token of an `Authorization: Bearer` header, as `OAuth2PasswordBearer` reads it, which may be empty.
///
/// # Errors
///
/// Returns [`InvalidCredentials::Repeated`] for a second `Authorization` header.
pub fn read_bearer_token(request: &Request) -> Result<Option<String>, InvalidCredentials> {
    let Some(authorization) = authorization(request)? else {
        return Ok(None);
    };
    let (scheme, token) = split_scheme(&authorization);
    Ok(scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.to_owned()))
}

/// The credentials of an `Authorization: Bearer` header, as `HTTPBearer` reads them, which needs a token.
///
/// # Errors
///
/// Returns [`InvalidCredentials::Repeated`] for a second `Authorization` header.
pub fn read_bearer_credentials(
    request: &Request,
) -> Result<Option<HttpAuthorizationCredentials>, InvalidCredentials> {
    let Some(authorization) = authorization(request)? else {
        return Ok(None);
    };
    let (scheme, credentials) = split_scheme(&authorization);
    let has_token = scheme.eq_ignore_ascii_case("bearer") && !credentials.is_empty();
    Ok(has_token.then(|| HttpAuthorizationCredentials {
        scheme: scheme.to_owned(),
        credentials: credentials.to_owned(),
    }))
}

/// The credentials of an `Authorization: Basic` header, or `None` without one.
///
/// # Errors
///
/// Returns [`InvalidCredentials::Undecodable`] when they do not decode, which FastAPI refuses
/// even when they are optional, and [`InvalidCredentials::Repeated`] for a second
/// `Authorization` header.
pub fn read_basic_credentials(
    request: &Request,
) -> Result<Option<HttpBasicCredentials>, InvalidCredentials> {
    let Some(authorization) = authorization(request)? else {
        return Ok(None);
    };
    let (scheme, encoded) = split_scheme(&authorization);
    if !scheme.eq_ignore_ascii_case("basic") {
        return Ok(None);
    }
    let undecodable = InvalidCredentials::Undecodable;
    let decoded = STANDARD.decode(encoded).map_err(|_| undecodable)?;
    let text = String::from_utf8(decoded)
        .ok()
        .filter(|text| text.is_ascii())
        .ok_or(undecodable)?;
    let (username, password) = text.split_once(':').ok_or(undecodable)?;
    Ok(Some(HttpBasicCredentials {
        username: username.to_owned(),
        password: password.to_owned(),
    }))
}

// the Authorization header, of which an empty one is none
fn authorization(request: &Request) -> Result<Option<Cow<'_, str>>, InvalidCredentials> {
    Ok(
        at_most_one(request.headers().get_all(AUTHORIZATION).iter())?
            .map(|value| decode_latin1(value.as_bytes()))
            .filter(|authorization| !authorization.is_empty()),
    )
}

// read lazily, so a long query keeps only the key
fn query_key(query: &str, name: &str) -> Result<Option<String>, InvalidCredentials> {
    let mut key = None;
    for pair in query_pairs(query) {
        let (found, value) = pair.map_err(|_| InvalidCredentials::Undecodable)?;
        if found == name {
            if key.is_some() {
                return Err(InvalidCredentials::Repeated);
            }
            key = Some(value.into_owned());
        }
    }
    Ok(key)
}

// the one item there is, if any, refusing a second
fn at_most_one<T>(mut items: impl Iterator<Item = T>) -> Result<Option<T>, InvalidCredentials> {
    let first = items.next();
    if items.next().is_some() {
        return Err(InvalidCredentials::Repeated);
    }
    Ok(first)
}

// FastAPI's get_authorization_scheme_param: split at the first space, and strip what follows
fn split_scheme(authorization: &str) -> (&str, &str) {
    let (scheme, parameter) = authorization.split_once(' ').unwrap_or((authorization, ""));
    (scheme, strip(parameter))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;
    use http::HeaderValue;

    use super::*;

    fn request(uri: &str, headers: &[(&str, &[u8])]) -> Request {
        let mut request = http::Request::builder().uri(uri);
        for (name, value) in headers {
            request = request.header(*name, HeaderValue::from_bytes(value).unwrap());
        }
        request.body(Bytes::new()).unwrap()
    }

    fn authorized(value: &str) -> Request {
        request("/", &[("authorization", value.as_bytes())])
    }

    fn key(request: &Request, location: ApiKeyLocation, name: &str) -> Option<String> {
        read_api_key(request, location, name).unwrap()
    }

    #[test]
    fn reads_a_key_sent_once_in_the_query_or_a_header() {
        let request = request("/?key=k&other=x", &[("x-key", b"h")]);

        assert_eq!(
            key(&request, ApiKeyLocation::Query, "key").as_deref(),
            Some("k")
        );
        assert_eq!(
            key(&request, ApiKeyLocation::Header, "X-Key").as_deref(),
            Some("h")
        );
        assert_eq!(key(&request, ApiKeyLocation::Query, "Key"), None);
    }

    #[test]
    fn refuses_a_query_that_does_not_decode_wherever_it_fails() {
        for uri in ["/?key=%zz", "/?other=%FF&key=k", "/?key=k&other=100%"] {
            assert_eq!(
                read_api_key(&request(uri, &[]), ApiKeyLocation::Query, "key"),
                Err(InvalidCredentials::Undecodable),
                "{uri}"
            );
        }
        assert_eq!(
            key(&request("/?k%65y=%41", &[]), ApiKeyLocation::Query, "key").as_deref(),
            Some("A")
        );
    }

    #[test]
    fn refuses_a_key_sent_twice_even_when_one_is_empty() {
        let request = request(
            "/?key=first&key=&other=x",
            &[
                ("x-key", b"one"),
                ("x-key", b"two"),
                ("cookie", b"session=; theme=dark; session=\"new\""),
            ],
        );

        for (location, name) in [
            (ApiKeyLocation::Query, "key"),
            (ApiKeyLocation::Header, "x-key"),
            (ApiKeyLocation::Cookie, "session"),
        ] {
            assert_eq!(
                read_api_key(&request, location, name),
                Err(InvalidCredentials::Repeated),
                "{name}"
            );
        }
        assert_eq!(
            key(&request, ApiKeyLocation::Cookie, "theme").as_deref(),
            Some("dark")
        );
    }

    #[test]
    fn refuses_a_cookie_key_beside_a_second_cookie_header() {
        let request = request("/", &[("cookie", b"session=a"), ("cookie", b"theme=dark")]);

        assert_eq!(
            read_api_key(&request, ApiKeyLocation::Cookie, "session"),
            Err(InvalidCredentials::Repeated)
        );
        assert_eq!(
            key(&self::request("/", &[]), ApiKeyLocation::Cookie, "session"),
            None
        );
    }

    #[test]
    fn an_empty_or_unreadable_key_is_no_key() {
        let request = request("/?key=", &[("x-key", b""), ("cookie", b"session=")]);

        assert_eq!(key(&request, ApiKeyLocation::Query, "key"), None);
        assert_eq!(key(&request, ApiKeyLocation::Header, "x-key"), None);
        assert_eq!(key(&request, ApiKeyLocation::Header, "x key"), None);
        assert_eq!(key(&request, ApiKeyLocation::Cookie, "session"), None);
    }

    #[test]
    fn decodes_header_keys_as_latin1() {
        let request = request("/", &[("x-key", b"caf\xe9")]);

        assert_eq!(
            key(&request, ApiKeyLocation::Header, "x-key").as_deref(),
            Some("café")
        );
    }

    #[test]
    fn reads_the_whole_authorization_header_whatever_its_scheme() {
        assert_eq!(
            read_authorization(&authorized("Whatever abc"))
                .unwrap()
                .as_deref(),
            Some("Whatever abc")
        );
        assert_eq!(read_authorization(&authorized("")), Ok(None));
        assert_eq!(read_authorization(&request("/", &[])), Ok(None));
    }

    fn bearer_token(request: &Request) -> Option<String> {
        read_bearer_token(request).unwrap()
    }

    #[test]
    fn reads_a_bearer_token_in_any_case_even_an_empty_one() {
        assert_eq!(
            bearer_token(&authorized("Bearer abc")).as_deref(),
            Some("abc")
        );
        assert_eq!(
            bearer_token(&authorized("bEARER  abc \t")).as_deref(),
            Some("abc")
        );
        assert_eq!(bearer_token(&authorized("Bearer")).as_deref(), Some(""));
        assert_eq!(bearer_token(&authorized("Basic abc")), None);
        assert_eq!(bearer_token(&authorized(" Bearer abc")), None);
        assert_eq!(bearer_token(&authorized("")), None);
        assert_eq!(bearer_token(&request("/", &[])), None);
    }

    #[test]
    fn reads_bearer_credentials_only_when_both_parts_are_there() {
        let credentials = read_bearer_credentials(&authorized("bearer abc"))
            .unwrap()
            .unwrap();

        assert_eq!(credentials.scheme, "bearer");
        assert_eq!(credentials.credentials, "abc");
        assert_eq!(read_bearer_credentials(&authorized("Bearer ")), Ok(None));
        assert_eq!(read_bearer_credentials(&authorized("Token abc")), Ok(None));
        assert_eq!(read_bearer_credentials(&request("/", &[])), Ok(None));
    }

    #[test]
    fn every_reader_of_the_authorization_header_refuses_a_second_one() {
        let request = request(
            "/",
            &[
                ("authorization", b"Basic dXNlcjpwYXNz"),
                ("authorization", b""),
            ],
        );
        let repeated = InvalidCredentials::Repeated;

        assert_eq!(read_authorization(&request), Err(repeated));
        assert_eq!(read_bearer_token(&request), Err(repeated));
        assert_eq!(read_bearer_credentials(&request), Err(repeated));
        assert_eq!(read_basic_credentials(&request), Err(repeated));
    }

    #[test]
    fn reads_basic_credentials_split_at_the_first_colon() {
        // "user:pass:word"
        let credentials = read_basic_credentials(&authorized("Basic dXNlcjpwYXNzOndvcmQ="))
            .unwrap()
            .unwrap();

        assert_eq!(credentials.username, "user");
        assert_eq!(credentials.password, "pass:word");
        assert_eq!(read_basic_credentials(&authorized("Bearer abc")), Ok(None));
        assert_eq!(read_basic_credentials(&request("/", &[])), Ok(None));
    }

    #[test]
    fn refuses_basic_credentials_that_do_not_decode() {
        // not base64, no colon ("user"), and not ASCII ("ü:x")
        for value in ["Basic ???", "Basic dXNlcg==", "Basic w7w6eA==", "Basic"] {
            assert_eq!(
                read_basic_credentials(&authorized(value)),
                Err(InvalidCredentials::Undecodable),
                "{value}"
            );
        }
    }

    #[test]
    fn leaves_secrets_out_of_debug_output() {
        let basic = read_basic_credentials(&authorized("Basic dXNlcjpwYXNz"))
            .unwrap()
            .unwrap();
        let bearer = read_bearer_credentials(&authorized("Bearer secret"))
            .unwrap()
            .unwrap();

        assert_eq!(
            format!("{basic:?}"),
            r#"HttpBasicCredentials { username: "user", .. }"#
        );
        assert_eq!(
            format!("{bearer:?}"),
            r#"HttpAuthorizationCredentials { scheme: "Bearer", .. }"#
        );
    }
}
