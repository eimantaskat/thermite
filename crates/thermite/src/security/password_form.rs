use std::fmt;

use serde::de::{Deserialize, Deserializer, Error};
use serde_json::Map;
use thermite_core::{Field, Schema, Value};

use crate::model::Model;

/// The login form of OAuth2's password flow, like FastAPI's `OAuth2PasswordRequestForm`, read with [`Form`](crate::Form).
///
/// A client posts it to the `token_url` of an `oauth2_password` scheme, as the docs'
/// Authorize button does. `grant_type` may be left out but must be `password` when sent; the
/// strict form, [`OAuth2PasswordRequestFormStrict`], requires it, as the spec does. Its `Debug`
/// leaves the password and the client secret out.
///
/// ```
/// use thermite::{Form, Json, OAuth2PasswordRequestForm, Value, post};
///
/// #[post("/token")]
/// async fn login(Form(form): Form<OAuth2PasswordRequestForm>) -> Json<Value> {
///     // a real app checks the password and makes a token
///     Json(serde_json::json!({"access_token": form.username, "token_type": "bearer"}))
/// }
/// ```
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OAuth2PasswordRequestForm {
    /// `password` when sent, which the form checks.
    pub grant_type: Option<String>,
    /// The user's name, or any other way the user is known, such as an email.
    pub username: String,
    /// The user's password.
    pub password: String,
    /// The scopes asked for, sent as one field separated by spaces, like FastAPI's `scopes`.
    pub scopes: Vec<String>,
    /// The client's id, for a client that sends it in the form.
    pub client_id: Option<String>,
    /// The client's secret, for a client that sends it in the form.
    pub client_secret: Option<String>,
}

/// The login form of OAuth2's password flow with `grant_type` required, like FastAPI's `OAuth2PasswordRequestFormStrict`.
///
/// It is read and checked as [`OAuth2PasswordRequestForm`] is, apart from `grant_type`.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OAuth2PasswordRequestFormStrict {
    /// Always `password`, which the form checks.
    pub grant_type: String,
    /// The user's name, or any other way the user is known, such as an email.
    pub username: String,
    /// The user's password.
    pub password: String,
    /// The scopes asked for, sent as one field separated by spaces, like FastAPI's `scopes`.
    pub scopes: Vec<String>,
    /// The client's id, for a client that sends it in the form.
    pub client_id: Option<String>,
    /// The client's secret, for a client that sends it in the form.
    pub client_secret: Option<String>,
}

const GRANT_TYPE: &str = "^password$";

// the fields FastAPI declares, in its order; the strict form drops the password formats, as FastAPI's does
fn fields(grant_type: Field, secret: fn() -> Schema) -> Vec<Field> {
    vec![
        grant_type,
        Field::new("username", Schema::string()),
        Field::new("password", secret()),
        Field::new("scope", Schema::string()).with_default(""),
        Field::new("client_id", Schema::string()).optional(),
        Field::new("client_secret", secret()).optional(),
    ]
}

// kept out of the compiler's list of models when a type is not one
#[diagnostic::do_not_recommend]
impl Model for OAuth2PasswordRequestForm {
    fn fields() -> Vec<Field> {
        let grant_type = Field::new("grant_type", Schema::string().pattern(GRANT_TYPE));
        fields(grant_type.optional(), Schema::password)
    }
}

#[diagnostic::do_not_recommend]
impl Model for OAuth2PasswordRequestFormStrict {
    fn fields() -> Vec<Field> {
        let grant_type = Field::new("grant_type", Schema::string().pattern(GRANT_TYPE));
        fields(grant_type, Schema::string)
    }
}

// the form is validated against the fields before it is read, so each value is a string or missing
impl<'de> Deserialize<'de> for OAuth2PasswordRequestForm {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut form = Map::<String, Value>::deserialize(deserializer)?;
        let mut take = |name: &str| match form.remove(name) {
            Some(Value::String(value)) => Ok(Some(value)),
            None | Some(Value::Null) => Ok(None),
            Some(_) => Err(D::Error::custom(format!("`{name}` is not a string"))),
        };
        let grant_type = take("grant_type")?;
        let username = take("username")?.ok_or_else(|| D::Error::missing_field("username"))?;
        let password = take("password")?.ok_or_else(|| D::Error::missing_field("password"))?;
        // like Python's `str.split()`
        let scopes = take("scope")?
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        Ok(Self {
            grant_type,
            username,
            password,
            scopes,
            client_id: take("client_id")?,
            client_secret: take("client_secret")?,
        })
    }
}

impl<'de> Deserialize<'de> for OAuth2PasswordRequestFormStrict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let form = OAuth2PasswordRequestForm::deserialize(deserializer)?;
        Ok(Self {
            grant_type: form
                .grant_type
                .ok_or_else(|| D::Error::missing_field("grant_type"))?,
            username: form.username,
            password: form.password,
            scopes: form.scopes,
            client_id: form.client_id,
            client_secret: form.client_secret,
        })
    }
}

// kept out of logs, unlike in FastAPI: the one place both forms leave the secrets out
fn redacted(
    formatter: &mut fmt::Formatter<'_>,
    name: &str,
    grant_type: &dyn fmt::Debug,
    username: &str,
    scopes: &[String],
    client_id: Option<&str>,
) -> fmt::Result {
    formatter
        .debug_struct(name)
        .field("grant_type", grant_type)
        .field("username", &username)
        .field("scopes", &scopes)
        .field("client_id", &client_id)
        .finish_non_exhaustive()
}

impl fmt::Debug for OAuth2PasswordRequestForm {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        redacted(
            formatter,
            "OAuth2PasswordRequestForm",
            &self.grant_type,
            &self.username,
            &self.scopes,
            self.client_id.as_deref(),
        )
    }
}

impl fmt::Debug for OAuth2PasswordRequestFormStrict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        redacted(
            formatter,
            "OAuth2PasswordRequestFormStrict",
            &self.grant_type,
            &self.username,
            &self.scopes,
            self.client_id.as_deref(),
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read<T: for<'de> Deserialize<'de>>(form: Value) -> Result<T, serde_json::Error> {
        T::deserialize(form)
    }

    #[test]
    fn splits_the_scope_field_at_whitespace() {
        let form: OAuth2PasswordRequestForm = read(json!({
            "username": "johndoe",
            "password": "secret",
            "scope": " me  items\tadmin "
        }))
        .unwrap();

        assert_eq!(form.scopes, ["me", "items", "admin"]);
        assert_eq!(form.grant_type, None);
        assert_eq!(form.client_id, None);
    }

    #[test]
    fn the_strict_form_needs_the_grant_type() {
        let without = json!({"username": "johndoe", "password": "secret"});
        let with = json!({"grant_type": "password", "username": "johndoe", "password": "secret", "client_secret": "s"});

        let error = read::<OAuth2PasswordRequestFormStrict>(without).unwrap_err();
        let form: OAuth2PasswordRequestFormStrict = read(with).unwrap();

        assert_eq!(error.to_string(), "missing field `grant_type`");
        assert_eq!(form.grant_type, "password");
        assert_eq!(form.client_secret.as_deref(), Some("s"));
    }

    #[test]
    fn refuses_a_value_that_is_not_a_string() {
        let error = read::<OAuth2PasswordRequestForm>(json!({"username": 1, "password": "secret"}))
            .unwrap_err();
        let missing = read::<OAuth2PasswordRequestForm>(json!({"username": "a"})).unwrap_err();

        assert_eq!(error.to_string(), "`username` is not a string");
        assert_eq!(missing.to_string(), "missing field `password`");
    }

    #[test]
    fn leaves_the_password_and_secret_out_of_debug_output() {
        let form: OAuth2PasswordRequestForm = read(json!({
            "username": "johndoe",
            "password": "hunter2",
            "client_secret": "shh"
        }))
        .unwrap();
        let strict: OAuth2PasswordRequestFormStrict = read(json!({
            "grant_type": "password",
            "username": "johndoe",
            "password": "hunter2"
        }))
        .unwrap();

        for shown in [format!("{form:?}"), format!("{strict:?}")] {
            assert!(shown.contains("johndoe"), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(!shown.contains("shh"), "{shown}");
        }
    }
}
