use std::convert::Infallible;
use std::future::{Future, ready};
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::header::SET_COOKIE;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use thermite_core::{Arguments, InvalidCookie, Request, Response, SetCookie};

use crate::extract::FromRequest;
use crate::requirements::Requirements;
use crate::response::{DefaultStatus, ReturnedError};

/// FastAPI's `response: Response` parameter: headers, cookies and a status added to the response the handler's return makes.
///
/// A handler and its dependencies take it as an argument, and each gets the same one for the
/// request, so a dependency can set a cookie too. What they add is put on the response once the
/// handler returns. As in FastAPI, nothing is added when the handler fails: when it returns
/// an `Err`, such as an [`HttpError`](crate::HttpError) or a `StatusCode`, or an extractor
/// rejects the request.
///
/// ```
/// use thermite::{
///     App, Json, Model, ResponseParts, RouteError, SetCookie, StatusCode, post, routes,
/// };
/// use serde::Serialize;
///
/// #[derive(Serialize, Model)]
/// #[model(unknown_fields = "ignore")]
/// struct Session {
///     user: String,
/// }
///
/// #[post("/login")]
/// async fn login(response: ResponseParts) -> Result<Json<Session>, thermite::Error> {
///     response.set_cookie(&SetCookie::new("session", "abc"))?;
///     response.insert_header("x-request-id", "42")?;
///     response.set_status(StatusCode::CREATED);
///     Ok(Json(Session {
///         user: "johndoe".to_owned(),
///     }))
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().routes(routes![login])
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct ResponseParts(Arc<Mutex<Parts>>);

#[derive(Debug, Default)]
struct Parts {
    status: Option<StatusCode>,
    headers: HeaderMap,
}

/// A header name or value that a header cannot hold, such as a name with a space or a value with a line break.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidHeader {
    /// The name holds a character a header name cannot, such as a space or a `:`.
    #[error("`{name}` is not a header name")]
    Name {
        /// The name as given.
        name: String,
    },
    /// The value holds a character a header cannot, such as a line break.
    #[error("the value given for the header `{name}` is not one a header can hold")]
    Value {
        /// The header's name.
        name: String,
    },
}

impl ResponseParts {
    /// Answers with `status` instead of the route's, as `response.status_code = ...` does in FastAPI.
    ///
    /// Like FastAPI, it changes the status of returned data, such as a `Json` or a `String`. A
    /// response that brings its own status keeps it: a [`Response`] built by hand, a
    /// [`Redirect`](crate::Redirect), or a `(StatusCode, T)` pair.
    pub fn set_status(&self, status: StatusCode) {
        self.parts().status = Some(status);
    }

    /// Sets the header `name` to `value`, in place of any value set before through these parts.
    ///
    /// The name is lowercased, and the value may be a `&str`, a `String`, a number or a [`HeaderValue`].
    ///
    /// # Errors
    ///
    /// [`InvalidHeader`] when the name or the value is not one a header can hold.
    pub fn insert_header<Value>(
        &self,
        name: impl AsRef<str>,
        value: Value,
    ) -> Result<(), InvalidHeader>
    where
        Value: TryInto<HeaderValue>,
    {
        let (name, value) = header(name.as_ref(), value)?;
        self.parts().headers.insert(name, value);
        Ok(())
    }

    /// Adds the header `name` beside any of the same name, as each cookie needs its own `Set-Cookie`.
    ///
    /// # Errors
    ///
    /// [`InvalidHeader`] when the name or the value is not one a header can hold.
    pub fn append_header<Value>(
        &self,
        name: impl AsRef<str>,
        value: Value,
    ) -> Result<(), InvalidHeader>
    where
        Value: TryInto<HeaderValue>,
    {
        let (name, value) = header(name.as_ref(), value)?;
        self.parts().headers.append(name, value);
        Ok(())
    }

    /// Sets a cookie, as Starlette's `response.set_cookie` does, in a `Set-Cookie` header of its own.
    ///
    /// # Errors
    ///
    /// [`InvalidCookie`] when the cookie cannot be written in a header, such as a name with a space.
    pub fn set_cookie(&self, cookie: &SetCookie) -> Result<(), InvalidCookie> {
        let value = cookie.to_header_value()?;
        self.parts().headers.append(SET_COOKIE, value);
        Ok(())
    }

    /// Deletes `cookie`, setting it [expired](SetCookie::expire): empty, with no time left.
    ///
    /// A browser deletes a cookie only for one of the same name, path and domain, and from a page
    /// over plain HTTP only for one that isn't `Secure`, so `cookie` is built as the one that was
    /// set; its value is ignored. A function building the cookie, called to set it and to delete
    /// it, keeps the two alike. A cookie set [`without_path`](SetCookie::without_path) is deleted
    /// only by a response to a request in the directory it was set from, so a cookie that will be
    /// deleted is better given an explicit [`path`](SetCookie::path).
    ///
    /// # Errors
    ///
    /// [`InvalidCookie`] when the cookie cannot be written in a header, as for
    /// [`set_cookie`](Self::set_cookie).
    pub fn delete_cookie(&self, cookie: &SetCookie) -> Result<(), InvalidCookie> {
        self.set_cookie(&cookie.clone().expire())
    }

    fn parts(&self) -> MutexGuard<'_, Parts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn header<Value>(name: &str, value: Value) -> Result<(HeaderName, HeaderValue), InvalidHeader>
where
    Value: TryInto<HeaderValue>,
{
    let header_name = HeaderName::try_from(name).map_err(|_| InvalidHeader::Name {
        name: name.to_owned(),
    })?;
    let value = value.try_into().map_err(|_| InvalidHeader::Value {
        name: name.to_owned(),
    })?;
    Ok((header_name, value))
}

// a route taking them puts one in each request, so its dependencies add to the same parts
impl FromRequest for ResponseParts {
    type Rejection = Infallible;

    fn require(requirements: &mut Requirements) {
        requirements.collect_response_parts();
    }

    fn from_request(
        request: &Request,
        _: &Arguments,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        ready(Ok(request
            .extensions()
            .get::<Self>()
            .cloned()
            .unwrap_or_default()))
    }
}

// FastAPI appends the headers beside those of the response, and sets the status only of returned data
pub(crate) fn add_parts(request: &Request, response: &mut Response) {
    let Some(parts) = request.extensions().get::<ResponseParts>() else {
        return;
    };
    if response.extensions().get::<ReturnedError>().is_some() {
        return;
    }
    let Parts { status, headers } = mem::take(&mut *parts.parts());
    if let Some(status) = status
        && response
            .extensions_mut()
            .remove::<DefaultStatus>()
            .is_some()
    {
        *response.status_mut() = status;
    }
    let mut name = None;
    for (next, value) in headers {
        name = next.or(name);
        if let Some(name) = &name {
            response.headers_mut().append(name, value);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use bytes::Bytes;

    use super::*;
    use crate::response::{IntoResponse, returned_data};

    fn request_with(parts: &ResponseParts) -> Request {
        let mut request = Request::new(Bytes::new());
        request.extensions_mut().insert(parts.clone());
        request
    }

    #[test]
    fn puts_the_headers_beside_those_of_the_response() {
        let parts = ResponseParts::default();
        parts.insert_header("x-a", "1").unwrap();
        parts.append_header("x-a", "2").unwrap();
        parts.insert_header("X-B", 3_u16).unwrap();
        parts.set_cookie(&SetCookie::new("theme", "dark")).unwrap();
        parts
            .delete_cookie(&SetCookie::new("old", "v").path("/old"))
            .unwrap();
        let mut response = "hi".into_response();
        response
            .headers_mut()
            .insert("x-a", HeaderValue::from_static("0"));

        add_parts(&request_with(&parts), &mut response);

        let values = |name| -> Vec<_> { response.headers().get_all(name).iter().collect() };
        assert_eq!(values("x-a"), ["0", "1", "2"]);
        assert_eq!(values("x-b"), ["3"]);
        let cookies = values("set-cookie");
        assert_eq!(
            cookies[0],
            "theme=dark; HttpOnly; Path=/; SameSite=lax; Secure"
        );
        let deleted = cookies[1].to_str().unwrap();
        assert!(deleted.starts_with("old=\"\"; expires="), "{deleted}");
        assert!(
            deleted.ends_with(" GMT; HttpOnly; Max-Age=0; Path=/old; SameSite=lax; Secure"),
            "{deleted}"
        );
    }

    #[test]
    fn an_inserted_header_replaces_one_set_before_through_the_parts() {
        let parts = ResponseParts::default();
        parts.append_header("x-a", "1").unwrap();
        parts.append_header("x-a", "2").unwrap();
        parts.insert_header("x-a", "3").unwrap();
        let mut response = Response::default();

        add_parts(&request_with(&parts), &mut response);

        assert_eq!(response.headers().get_all("x-a").iter().count(), 1);
        assert_eq!(response.headers()["x-a"], "3");
    }

    #[test]
    fn sets_the_status_of_returned_data_only() {
        let parts = ResponseParts::default();
        parts.set_status(StatusCode::ACCEPTED);
        let mut data = returned_data(Response::default());
        let mut built = Response::default();

        add_parts(&request_with(&parts), &mut data);
        parts.set_status(StatusCode::ACCEPTED);
        add_parts(&request_with(&parts), &mut built);

        assert_eq!(data.status(), StatusCode::ACCEPTED);
        assert!(data.extensions().get::<DefaultStatus>().is_none());
        assert_eq!(built.status(), StatusCode::OK);
    }

    #[test]
    fn a_request_without_parts_leaves_the_response_as_it_is() {
        let mut response = returned_data(Response::default());

        add_parts(&Request::new(Bytes::new()), &mut response);

        assert!(response.headers().is_empty());
        assert!(response.extensions().get::<DefaultStatus>().is_some());
    }

    #[test]
    fn refuses_what_a_header_cannot_hold_naming_the_header() {
        let parts = ResponseParts::default();

        assert_eq!(
            parts.insert_header("bad name", "1"),
            Err(InvalidHeader::Name {
                name: "bad name".to_owned()
            })
        );
        assert_eq!(
            parts.append_header("x-a", "line\nbreak"),
            Err(InvalidHeader::Value {
                name: "x-a".to_owned()
            })
        );
        assert!(parts.set_cookie(&SetCookie::new("bad key", "v")).is_err());
        assert_eq!(
            parts.delete_cookie(&SetCookie::new("k", "v").path("k")),
            Err(InvalidCookie::Path {
                name: "k".to_owned()
            })
        );
        assert!(parts.parts().headers.is_empty());
        assert_eq!(
            InvalidHeader::Value {
                name: "x-a".to_owned()
            }
            .to_string(),
            "the value given for the header `x-a` is not one a header can hold"
        );
    }
}
