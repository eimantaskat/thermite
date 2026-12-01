# Security

This page builds FastAPI's "Simple OAuth2 with Password and Bearer": a client sends a username and password to `/token`, gets a token back, and sends the token with each request in an `Authorization: Bearer ...` header.

## The scheme

```rust
{{#include ../../../docs_src/src/bin/security.rs:imports}}

{{#include ../../../docs_src/src/bin/security.rs:scheme}}
```

`#[derive(SecurityScheme)]` with `oauth2_password` is FastAPI's `OAuth2PasswordBearer(tokenUrl="token")`.
`Token` holds the token from the `Authorization` header, and a handler or dependency that takes a `Token` gets it.

A request without the header is answered with a 401, and the handler is not called.
The answer has `WWW-Authenticate: Bearer` and this body:

```json
{"detail":"Not authenticated"}
```

The docs list the scheme:

```json
"securitySchemes": {
  "OAuth2PasswordBearer": {
    "type": "oauth2",
    "flows": {"password": {"scopes": {}, "tokenUrl": "token"}}
  }
}
```

Every route that needs a `Token` is marked with `"security": [{"OAuth2PasswordBearer": []}]`, so Swagger UI shows a lock next to it.
The "Authorize" button at the top of `/docs` asks for a username and password, sends them to `/token`, and adds the token to each request it makes from then on.

The other schemes are written the same way:

- `#[security(api_key, header = "x-key")]`, or `query = ...`, or `cookie = ...`, holding a `String`;
- `#[security(http_basic)]`, holding an `HttpBasicCredentials` with `username` and `password`; `realm = "..."` names the realm in the 401's `WWW-Authenticate: Basic realm="..."`;
- `#[security(http_bearer)]`, holding an `HttpAuthorizationCredentials`; `bearer_format = "JWT"` tells the docs what the token is;
- `#[security(oauth2_authorization_code, authorization_url = "...", token_url = "...")]`, FastAPI's `OAuth2AuthorizationCodeBearer`, holding the token as a `String`, like `oauth2_password`;
- `#[security(open_id_connect, open_id_connect_url = "...")]`, FastAPI's `OpenIdConnect`, holding the whole `Authorization` header, which it leaves to the app to check, as FastAPI does.

Both OAuth2 schemes also take `refresh_url = "..."` and `scopes("me" = "Read information about the current user.", ...)`, the scopes a client can ask for, which [OAuth2 scopes](../advanced/oauth2-scopes.md) puts to use.

Taking `Option<Token>` in place of `Token` makes the credentials optional, as `auto_error=False` does in FastAPI: a request without them gets `None` instead of a 401.
Credentials that are there but invalid still answer 401: basic credentials that don't decode, and an API key sent twice. A second `Authorization` or `Cookie` header answers 400 before any scheme reads it ([defaults and limits](../advanced/defaults-and-limits.md#a-value-given-twice)).

## The users

This example keeps its users in a list:

```rust
{{#include ../../../docs_src/src/bin/security.rs:users}}
```

`static` declares a value that lives for the whole run of the program.
`&'static str` is a borrowed string that lives that long too: string literals are stored in the program itself, so they always are.
`find_user` hands back a `&'static StoredUser`, a reference into the list that never stops being valid, so the caller can keep it as long as it likes.

## Logging in

```rust
{{#include ../../../docs_src/src/bin/security.rs:login}}
```

The username and password come as a form, as OAuth2 requires, which `OAuth2PasswordRequestForm` reads as FastAPI's class of the same name does; [Form data](request-forms.md) covers forms.
It has the fields of the spec: `username`, `password`, the optional `grant_type`, `client_id` and `client_secret`, and the `scopes` asked for, sent as one `scope` field separated by spaces.
A `grant_type` other than `password` is refused with a 422; `OAuth2PasswordRequestFormStrict` requires it, as FastAPI's strict form does.
Both mark `password` and `client_secret` as passwords, so the docs hide what is typed and a 422 echoes them as `"**********"`.
`Some(user) if ...` is a pattern with a guard: it matches only when a user was found and the guard is true, and anything else falls through to `_`.

Sending `username=johndoe` and `password=secret` answers:

```json
{"access_token":"johndoe","token_type":"bearer"}
```

A wrong password answers 400:

```json
{"detail":"Incorrect username or password"}
```

As in FastAPI's example, the token is just the username, so anyone can make one.
A real app hashes the stored passwords and signs its tokens, for example as JWTs.
Crates such as `argon2` and `jsonwebtoken` do that work.

## The current user

The token turns into a user in a dependency, and a second dependency refuses disabled users:

```rust
{{#include ../../../docs_src/src/bin/security.rs:current_user}}
```

`let ... else` unpacks a value or leaves the function: `let Some(stored) = ... else { return ... }` binds `stored` when there is a user and returns the error when there isn't.

With `Authorization: Bearer johndoe`, `/users/me` answers:

```json
{"username":"johndoe","full_name":"John Doe"}
```

A token that names nobody answers 401 with `WWW-Authenticate: Bearer`:

```json
{"detail":"Invalid authentication credentials"}
```

and `Bearer alice`, a disabled user, answers 400:

```json
{"detail":"Inactive user"}
```

`HttpError::with_header` adds the `WWW-Authenticate` header that OAuth2 asks for, as `headers={"WWW-Authenticate": "Bearer"}` does on FastAPI's `HTTPException`.

The routes are listed in `app()`, and `main` is the same as in [First steps](first-steps.md):

```rust
{{#include ../../../docs_src/src/bin/security.rs:app}}
```

`cargo run -p docs_src --bin security` runs this page's app.

## In production

The token goes with every request in the `Authorization` header and the password with the login form, so anyone who can read the traffic can use them: a deployed app is served over HTTPS only.
[In production](../deployment/index.md#in-production) lists what a deployed app adds: HTTPS at a gateway, with its redirect and `Strict-Transport-Security`, `TrustedHostMiddleware` and `SecurityHeadersMiddleware`.
A token kept in a [cookie](../advanced/response-parts.md#cookies) rather than a header is `Secure` and `HttpOnly` already, so the browser sends it only over HTTPS and the page's scripts cannot read it.

## Testing it

```rust
{{#include ../../../docs_src/src/bin/security.rs:test}}
```
