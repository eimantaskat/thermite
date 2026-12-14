use super::assets::REDOC_BUNDLE;
use super::{escape_html, under};

// the ReDoc page with the bundle served beside it, in the browser's own fonts since its CSP refuses web fonts
pub(super) fn page(title: &str, openapi_url: &str, page_url: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<title>{title} - ReDoc</title>
<!-- needed for adaptive design -->
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1">
</head>
<body>
<noscript>
    ReDoc requires Javascript to function. Please enable it to browse the documentation.
</noscript>
<redoc spec-url="{openapi_url}"></redoc>
<script src="{bundle}"> </script>
</body>
</html>"#,
        title = escape_html(title),
        openapi_url = escape_html(openapi_url),
        bundle = escape_html(&under(page_url, &REDOC_BUNDLE.file_name())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_redoc_at_the_document_and_its_bundle() {
        let page = page("Todos", "/api/openapi.json", "/api/redoc");

        assert!(page.contains("<title>Todos - ReDoc</title>"));
        assert!(page.contains(r#"<redoc spec-url="/api/openapi.json"></redoc>"#));
        assert!(page.contains(&format!(
            r#"<script src="/api/redoc/{}">"#,
            REDOC_BUNDLE.file_name()
        )));
        assert!(!page.contains("<style>"));
    }

    #[test]
    fn escapes_the_title_and_the_path() {
        let page = page("<Tom & Jerry>", "/\"><script>", "/redoc");

        assert!(page.contains("<title>&lt;Tom &amp; Jerry&gt; - ReDoc</title>"));
        assert!(page.contains(r#"spec-url="/&quot;&gt;&lt;script&gt;""#));
    }
}
