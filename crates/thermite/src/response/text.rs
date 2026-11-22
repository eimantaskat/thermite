use http::StatusCode;
use thermite_core::{Body, Response, ResponseDescription, Schema};

use super::{IntoResponse, SUCCESSFUL_RESPONSE, returned_data, with_content_type};

/// FastAPI's `HTMLResponse`: a page of HTML, which the docs list as `text/html`, as `response_class=HTMLResponse` does.
///
/// It is returned data, so the route's `status` and [`ResponseParts`](crate::ResponseParts) apply to it.
///
/// ```
/// use thermite::{App, Html, RouteError, get, routes};
///
/// #[get("/")]
/// async fn home() -> Html<&'static str> {
///     Html("<h1>Look ma! HTML!</h1>")
/// }
///
/// fn app() -> Result<App, RouteError> {
///     App::new().routes(routes![home])
/// }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Html<T>(pub T);

/// FastAPI's `PlainTextResponse`: text, which the docs list as `text/plain`, where a `String` returned lists nothing.
///
/// It is returned data, so the route's `status` and [`ResponseParts`](crate::ResponseParts) apply to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PlainText<T>(pub T);

impl<T: Into<Body>> IntoResponse for Html<T> {
    fn describe() -> Vec<ResponseDescription> {
        vec![text_success("text/html")]
    }

    fn into_response(self) -> Response {
        text(self.0, "text/html; charset=utf-8")
    }
}

impl<T: Into<Body>> IntoResponse for PlainText<T> {
    fn describe() -> Vec<ResponseDescription> {
        vec![text_success("text/plain")]
    }

    fn into_response(self) -> Response {
        text(self.0, "text/plain; charset=utf-8")
    }
}

fn text_success(media_type: &'static str) -> ResponseDescription {
    ResponseDescription::new(StatusCode::OK, SUCCESSFUL_RESPONSE)
        .with_schema(Schema::string())
        .with_media_type(media_type)
}

fn text(body: impl Into<Body>, content_type: &'static str) -> Response {
    returned_data(with_content_type(Response::new(body.into()), content_type))
}

#[cfg(test)]
mod tests {
    use http::header::CONTENT_TYPE;

    use super::*;
    use crate::response::DefaultStatus;

    #[test]
    fn sends_html_and_text_with_their_media_type_as_returned_data() {
        let page = Html("<p>hi</p>").into_response();
        let text = PlainText(String::from("hi")).into_response();

        assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(text.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
        assert_eq!(
            page.body().as_bytes().map(AsRef::as_ref),
            Some(&b"<p>hi</p>"[..])
        );
        assert!(page.extensions().get::<DefaultStatus>().is_some());
        assert!(text.extensions().get::<DefaultStatus>().is_some());
    }

    #[test]
    fn documents_a_string_under_the_media_type() {
        assert_eq!(
            Html::<String>::describe(),
            [
                ResponseDescription::new(StatusCode::OK, SUCCESSFUL_RESPONSE)
                    .with_schema(Schema::string())
                    .with_media_type("text/html")
            ]
        );
        assert_eq!(
            PlainText::<&str>::describe(),
            [
                ResponseDescription::new(StatusCode::OK, SUCCESSFUL_RESPONSE)
                    .with_schema(Schema::string())
                    .with_media_type("text/plain")
            ]
        );
    }
}
