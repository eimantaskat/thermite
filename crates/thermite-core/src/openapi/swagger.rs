use super::assets::{OAUTH2_REDIRECT, SWAGGER_UI_BUNDLE, SWAGGER_UI_CSS, SWAGGER_UI_INIT};
use super::{escape_html, under};

/// Where the page Swagger UI's OAuth2 login returns to is served, under Swagger UI's path.
pub(super) const OAUTH2_REDIRECT_PAGE: &str = "oauth2-redirect";

// FastAPI's Swagger UI page, with the files served beside it and the settings in a script of its own
pub(super) fn page(title: &str, openapi_url: &str, page_url: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<link type="text/css" rel="stylesheet" href="{css}">
<title>{title} - Swagger UI</title>
</head>
<body>
<div id="swagger-ui">
</div>
<script src="{bundle}"></script>
<script src="{init}" data-openapi-url="{openapi_url}" data-oauth2-redirect-url="{redirect}"></script>
</body>
</html>"#,
        css = escape_html(&under(page_url, &SWAGGER_UI_CSS.file_name())),
        title = escape_html(title),
        bundle = escape_html(&under(page_url, &SWAGGER_UI_BUNDLE.file_name())),
        init = escape_html(&under(page_url, &SWAGGER_UI_INIT.file_name())),
        openapi_url = escape_html(openapi_url),
        redirect = escape_html(&under(page_url, OAUTH2_REDIRECT_PAGE)),
    )
}

// swagger-ui-dist's oauth2-redirect.html, loading its script from beside Swagger UI
pub(super) fn oauth2_redirect_page(page_url: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en-US">
<head>
<meta charset="utf-8">
<title>Swagger UI: OAuth2 Redirect</title>
</head>
<body>
<script src="{script}"></script>
</body>
</html>"#,
        script = escape_html(&under(page_url, &OAUTH2_REDIRECT.file_name())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_swagger_ui_at_the_document_and_its_files() {
        let page = page("Todos", "/api/openapi.json", "/api/docs");

        assert!(page.contains("<title>Todos - Swagger UI</title>"));
        assert!(page.contains(r#"data-openapi-url="/api/openapi.json""#));
        assert!(page.contains(r#"data-oauth2-redirect-url="/api/docs/oauth2-redirect""#));
        assert!(page.contains(&format!(
            r#"<script src="/api/docs/{}"></script>"#,
            SWAGGER_UI_BUNDLE.file_name()
        )));
        assert!(page.contains(&format!(
            r#"href="/api/docs/{}""#,
            SWAGGER_UI_CSS.file_name()
        )));
        assert!(!page.contains("<script>"));
    }

    #[test]
    fn escapes_the_title_and_the_paths() {
        let page = page("<Tom & Jerry's \"API\">", "/\"><script>", "/d\"");

        assert!(
            page.contains("<title>&lt;Tom &amp; Jerry&#x27;s &quot;API&quot;&gt; - Swagger UI")
        );
        assert!(page.contains(r#"data-openapi-url="/&quot;&gt;&lt;script&gt;""#));
        assert!(page.contains(r#"data-oauth2-redirect-url="/d&quot;/oauth2-redirect""#));
    }

    #[test]
    fn the_redirect_page_loads_its_script_from_beside_swagger_ui() {
        let page = oauth2_redirect_page("/api/docs");

        assert!(page.contains(&format!(
            r#"<script src="/api/docs/{}"></script>"#,
            OAUTH2_REDIRECT.file_name()
        )));
    }
}
