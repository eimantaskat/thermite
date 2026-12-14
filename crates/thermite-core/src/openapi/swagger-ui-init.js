// Starts Swagger UI with the page's settings. The page passes the document's URL and the OAuth2
// redirect page's path as data attributes, so it needs no inline script under its CSP.
(function () {
  "use strict";
  var settings = document.currentScript.dataset;
  window.ui = SwaggerUIBundle({
    url: settings.openapiUrl,
    oauth2RedirectUrl: new URL(settings.oauth2RedirectUrl, window.location.href).href,
    dom_id: "#swagger-ui",
    layout: "BaseLayout",
    deepLinking: true,
    showExtensions: true,
    showCommonExtensions: true,
    presets: [SwaggerUIBundle.presets.apis],
  });
})();
