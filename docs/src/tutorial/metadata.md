# Metadata and docs URLs

What `FastAPI(...)` takes for the docs, the title, a description, a contact and the rest, is set on the `App`.
These settings, and the docs themselves, need the `openapi` feature, as [Cargo features](../advanced/features.md) explains:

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
`.tag(Tag::new(...))` describes one, like an entry of FastAPI's `openapi_tags`:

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

`.openapi_path` moves the schema, and `.docs_path` moves Swagger UI, which reads the schema from its new path.
Here Swagger UI is at `/documentation`, and `/docs` is a 404.

ReDoc, a second view of the same schema, is at `/redoc` unless `.redoc_path` moves it.
`.without_redoc()` turns it off, as `redoc_url=None` does in FastAPI, and `.without_docs()` turns Swagger UI off, as `docs_url=None` does; each keeps the schema and the other page.
`.without_openapi()` turns off all three, as `openapi_url=None` does, since the docs pages have nothing to read without the schema.

Two of the schema and the docs pages at the same path stop the app starting, and so does a `GET` route at one of their paths, which could never answer.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/metadata.rs:test}}
```
