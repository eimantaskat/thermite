use super::escape_html;

// FastAPI's ReDoc page, loaded from the same CDN
pub(super) fn page(title: &str, openapi_path: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<title>{title} - ReDoc</title>
<!-- needed for adaptive design -->
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1">
<link href="https://fonts.googleapis.com/css?family=Montserrat:300,400,700|Roboto:300,400,700" rel="stylesheet">
<!--
ReDoc doesn't change outer page styles
-->
<style>
  body {{
    margin: 0;
    padding: 0;
  }}
</style>
</head>
<body>
<noscript>
    ReDoc requires Javascript to function. Please enable it to browse the documentation.
</noscript>
<redoc spec-url="{url}"></redoc>
<script src="https://cdn.jsdelivr.net/npm/redoc@2/bundles/redoc.standalone.js"> </script>
</body>
</html>"#,
        title = escape_html(title),
        url = escape_html(openapi_path),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_redoc_at_the_document() {
        let page = page("Todos", "/api/openapi.json");

        assert!(page.contains("<title>Todos - ReDoc</title>"));
        assert!(page.contains(r#"<redoc spec-url="/api/openapi.json"></redoc>"#));
    }

    #[test]
    fn escapes_the_title_and_the_path() {
        let page = page("<Tom & Jerry>", "/\"><script>");

        assert!(page.contains("<title>&lt;Tom &amp; Jerry&gt; - ReDoc</title>"));
        assert!(page.contains(r#"spec-url="/&quot;&gt;&lt;script&gt;""#));
    }
}
