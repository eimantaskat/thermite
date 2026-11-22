# OAuth2 scopes

A scope is a permission a token carries, such as `me` to read your own profile or `items` to read your items.
A client asks for scopes when it logs in, and each route says which ones it requires.
This page builds FastAPI's "OAuth2 scopes" example on top of [Security](../tutorial/security.md).

## The scheme

```rust
{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:imports}}

{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:scheme}}
```

`scopes(...)` lists the scopes a client can ask for, each with what it allows, like the `scopes={...}` of FastAPI's `OAuth2PasswordBearer`.
The docs list them in the scheme:

```json
"OAuth2PasswordBearer": {
  "type": "oauth2",
  "flows": {"password": {"scopes": {"me": "Read information about the current user.", "items": "Read items."}, "tokenUrl": "token"}}
}
```

The "Authorize" button in `/docs` then shows a checkbox for each, and logs in asking for those checked.

## Logging in

```rust
{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:login}}
```

`OAuth2PasswordRequestForm` reads the scopes the client asked for from the form's `scope` field, separated by spaces, into `form.scopes`.
A real app checks which of them the user may have and puts them in a signed token, such as a JWT; here the token is just the username and the scopes, `johndoe:me,items`.

## Checking the scopes

```rust
{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:current_user}}
```

`SecurityScopes` is FastAPI's class of the same name: an extractor holding the scopes the route requires.
`scope_string()` joins them with spaces, as `scope_str` does, for the `WWW-Authenticate: Bearer scope="items me"` challenge that tells the client what was missing.

`(SecurityScopes, Token)` in `Needs` asks for two extractors at once, and `resolve` takes them apart with the pattern `(required, Token(token))`.
`let refuse = |detail: &str| ...` is a closure, Rust's `lambda`: it borrows `challenge` from around it, so each error it makes gets a copy of the same header.

## The routes

```rust
{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:routes}}
```

`scopes("me")` in the route attribute is FastAPI's `Security(get_current_active_user, scopes=["me"])`.
With a token for `me` only, `/users/me` answers, and `/users/me/items` refuses with a 401:

```json
{"detail":"Not enough permissions"}
```

`/status` requires no scopes, so `SecurityScopes` is empty there and any valid token will do.
The docs list each route's scopes beside its scheme: `"security": [{"OAuth2PasswordBearer": ["items", "me"]}]` on `/users/me/items`.

In FastAPI, scopes belong to a dependency, and add up through the dependencies that need it: FastAPI's example gives `items` to the route and `me` to the active-user dependency it goes through.
In Thermite the scopes belong to the route, so a route writes all of them, as `scopes("items", "me")` does here.
A handler added by method takes them as `.scopes(["items", "me"])`, and `Router::scopes` adds scopes to every route of a router, ahead of the route's own.
Since the scopes are apart from what checks them, a route with scopes where nothing takes `SecurityScopes` would list them in the docs without requiring them, so the app refuses to start:

```text
GET /token requires the scopes ["admin"], but nothing it runs takes SecurityScopes to check them
```

The docs list a route's scopes beside its OAuth2 and OpenID Connect schemes, the ones OpenAPI gives scopes to; FastAPI lists them beside every scheme a scoped dependency reads, an API key too.

`cargo run -p docs_src --bin oauth2_scopes` runs this page's app.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/oauth2_scopes.rs:test}}
```
