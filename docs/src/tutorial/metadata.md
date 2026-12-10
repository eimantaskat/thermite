# Metadata and docs URLs

What `FastAPI(...)` takes for the docs, the title, a description, a contact and the rest, is set on the `App`.
These settings and the document need the `openapi` feature, and the Swagger UI page below the `docs-ui` feature, as [Cargo features](../advanced/features.md) explains:

```rust
{{#include ../../../docs_src/src/bin/metadata.rs:imports}}

{{#include ../../../docs_src/src/bin/metadata.rs:app}}
```

`cargo run -p docs_src --bin metadata` runs this page's app, and `main` is the same as in [First steps](first-steps.md).

## Metadata for the API

| FastAPI | Thermite |
| --- | --- |
| `title="ChimichangApp"` | `.title("ChimichangApp")`, `Thermite` unless set |
| `summary="..."` | `.summary("...")` |
| `description="..."` | `.description("...")`, in Markdown |
| `version="0.0.1"` | `.version("0.0.1")`, `0.1.0` unless set |
| `terms_of_service="http://..."` | `.terms_of_service("http://...")` |
| `contact={"name": ..., "url": ..., "email": ...}` | `.contact(Contact::new().name(...).url(...).email(...))` |
| `license_info={"name": ..., "identifier": ...}` | `.license(License::spdx(name, identifier))` |
| `license_info={"name": ..., "url": ...}` | `.license(License::with_url(name, url))` |

The schema at `/api/v1/openapi.json` starts with what was given, in FastAPI's order:

```json
"info": {
  "title": "ChimichangApp",
  "summary": "Deadpool's favorite app. Nuff said.",
  "description": "ChimichangApp API helps you do awesome stuff. 🚀\n\n## Items\n\n...",
  "termsOfService": "http://example.com/terms/",
  "contact": {
    "name": "Deadpoolio the Amazing",
    "url": "http://x-force.example.com/contact/",
    "email": "dp@x-force.example.com"
  },
  "license": {"name": "Apache 2.0", "identifier": "Apache-2.0"},
  "version": "0.0.1"
}
```

Swagger UI and ReDoc show the summary under the title and the description, as Markdown, below it.
The title is also the title of each docs page, `ChimichangApp - Swagger UI`.

A license names an SPDX identifier or a URL, never both, as OpenAPI asks, so each has a constructor of its own; `License::new(name)` names neither.
A `Contact` has only the parts given: `Contact::new().email("dp@x-force.example.com")` is listed as `{"email": "dp@x-force.example.com"}`.

## Metadata for tags

The tags of the routes come from the routers, as on [Bigger applications](bigger-applications.md), or from the route itself, as on [Route settings in the docs](path-operation-configuration.md).
`.tag_metadata(Tag::new(...))` describes one, like an entry of FastAPI's `openapi_tags`:

```rust
{{#include ../../../docs_src/src/bin/metadata.rs:tags}}
```

The docs list the tags last, in the order they were added:

```json
"tags": [
  {
    "name": "users",
    "description": "Operations with users. The **login** logic is also here."
  },
  {
    "name": "items",
    "description": "Manage items. So _fancy_ they have their own docs.",
    "externalDocs": {"description": "Items external docs", "url": "https://example.com/items/"}
  }
]
```

Swagger UI shows the routes of each tag under its description, the tags in this order, then any tag that is used but not described.
A tag added again under the same name replaces the first, in its place, where FastAPI would list both.

## Docs URLs

```rust
{{#include ../../../docs_src/src/bin/metadata.rs:urls}}
```

`.docs` takes a [`DocsPaths`](../api/thermite/struct.DocsPaths.html), which says where each part is served; an app given none serves none of them.
`DocsPaths::new()` puts the schema at `/openapi.json`, and `.openapi` moves it, like FastAPI's `openapi_url`.
Each docs page is served only when named: `.swagger_ui` is FastAPI's `docs_url` and `.redoc` its `redoc_url`, and both read the schema from wherever it is.
Here Swagger UI is at `/documentation`, reading `/api/v1/openapi.json`, and there is no ReDoc; `/docs` and `/redoc` are 404s.
Leaving a page out is how FastAPI's `docs_url=None` and `redoc_url=None` are written, and leaving out `.docs` how `openapi_url=None` is.

The pages need the `docs-ui` feature, which builds Swagger UI and ReDoc into the app, so they load nothing from another site.
Their files are served under each page's path, such as `/documentation/swagger-ui-bundle.<hash>.js`, and Swagger UI's OAuth2 login returns to `/documentation/oauth2-redirect`.
The settings above, the title and the rest, describe the API in the schema; an app whose docs are off keeps them, unused.

Two of the schema, the pages and their files at the same path stop the app starting, and so does a `GET` or `HEAD` route whose fixed path is one of theirs, which could never answer; a route with a parameter, such as `/{page}`, still answers its other paths.
A path holding `?`, `#`, whitespace or a non-ASCII character, which no request's path can match, stops it too.

Swagger UI's `Content-Security-Policy` lets the page reach the app and the origins the schema names: its servers and the token, refresh and OpenID Connect URLs of its security schemes.
An OpenID Connect provider's discovery document can name a token endpoint on another origin, as Google's does, and Swagger UI's login then can't reach it.
The policy is not widened from what that document says, since it is fetched from elsewhere while the app runs.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/metadata.rs:test}}
```
