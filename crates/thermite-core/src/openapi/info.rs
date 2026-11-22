use serde_json::Value;

use crate::schema::{JsonSchema, entries};

/// Who to contact about the API, the `contact` of FastAPI's `FastAPI(...)`.
///
/// ```
/// use thermite_core::Contact;
///
/// let contact = Contact::new()
///     .name("Deadpoolio")
///     .url("http://x-force.example.com/contact/")
///     .email("dp@x-force.example.com");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contact {
    name: Option<String>,
    url: Option<String>,
    email: Option<String>,
}

impl Contact {
    /// A contact with nothing set yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The name of the person or organisation to contact.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// A URL with the contact's details.
    #[must_use]
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// An email address to write to.
    #[must_use]
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    pub(crate) fn to_json(&self) -> Value {
        let fields = [
            ("name", &self.name),
            ("url", &self.url),
            ("email", &self.email),
        ];
        Value::Object(optional_entries(fields))
    }
}

/// The API's license, the `license_info` of FastAPI's `FastAPI(...)`.
///
/// OpenAPI lets a license name an SPDX identifier or a URL, not both, so each has a constructor of its own.
///
/// ```
/// use thermite_core::License;
///
/// let apache = License::spdx("Apache 2.0", "Apache-2.0");
/// let mit = License::with_url("MIT", "https://opensource.org/licenses/MIT");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct License {
    name: String,
    pointer: Option<LicensePointer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LicensePointer {
    Identifier(String),
    Url(String),
}

impl License {
    /// A license known only by its name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pointer: None,
        }
    }

    /// A license with its SPDX identifier, such as `MIT` or `Apache-2.0`.
    #[must_use]
    pub fn spdx(name: impl Into<String>, identifier: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pointer: Some(LicensePointer::Identifier(identifier.into())),
        }
    }

    /// A license with the URL of its text.
    #[must_use]
    pub fn with_url(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pointer: Some(LicensePointer::Url(url.into())),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut license = entries([("name", self.name.clone().into())]);
        match &self.pointer {
            Some(LicensePointer::Identifier(identifier)) => {
                license.insert("identifier".to_owned(), identifier.clone().into());
            }
            Some(LicensePointer::Url(url)) => {
                license.insert("url".to_owned(), url.clone().into());
            }
            None => {}
        }
        Value::Object(license)
    }
}

/// A tag the docs describe, one of the `openapi_tags` of FastAPI's `FastAPI(...)`.
///
/// The docs list the tags in the order the app adds them, and show the operations of each tag
/// under its description.
///
/// ```
/// use thermite_core::{ExternalDocs, Tag};
///
/// let items = Tag::new("items")
///     .description("Manage items. So _fancy_ they have their own docs.")
///     .external_docs(ExternalDocs::new("https://example.com/items/").description("Items external docs"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    name: String,
    description: Option<String>,
    external_docs: Option<ExternalDocs>,
}

impl Tag {
    /// The tag of this name, as routes and routers give it.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            external_docs: None,
        }
    }

    /// Describes the tag, in Markdown.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Links the tag to docs elsewhere.
    #[must_use]
    pub fn external_docs(mut self, external_docs: ExternalDocs) -> Self {
        self.external_docs = Some(external_docs);
        self
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut tag = entries([("name", self.name.clone().into())]);
        if let Some(description) = &self.description {
            tag.insert("description".to_owned(), description.clone().into());
        }
        if let Some(external_docs) = &self.external_docs {
            tag.insert("externalDocs".to_owned(), external_docs.to_json());
        }
        Value::Object(tag)
    }
}

/// A link to docs outside the API's own, which a [`Tag`] can carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDocs {
    url: String,
    description: Option<String>,
}

impl ExternalDocs {
    /// A link to `url`.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            description: None,
        }
    }

    /// Says what the link leads to, in Markdown.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    fn to_json(&self) -> Value {
        let mut docs = JsonSchema::new();
        if let Some(description) = &self.description {
            docs.insert("description".to_owned(), description.clone().into());
        }
        docs.insert("url".to_owned(), self.url.clone().into());
        Value::Object(docs)
    }
}

pub(super) fn optional_entries<'field>(
    fields: impl IntoIterator<Item = (&'static str, &'field Option<String>)>,
) -> JsonSchema {
    fields
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value.clone()?.into())))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn writes_only_the_contact_details_given_in_fastapis_order() {
        let full = Contact::new()
            .email("dp@x-force.example.com")
            .url("http://x-force.example.com/contact/")
            .name("Deadpoolio");

        assert_eq!(
            full.to_json().to_string(),
            r#"{"name":"Deadpoolio","url":"http://x-force.example.com/contact/","email":"dp@x-force.example.com"}"#
        );
        assert_eq!(
            Contact::new().email("a@b.c").to_json(),
            json!({"email": "a@b.c"})
        );
    }

    #[test]
    fn writes_a_license_with_its_identifier_or_its_url() {
        assert_eq!(
            License::spdx("Apache 2.0", "Apache-2.0").to_json(),
            json!({"name": "Apache 2.0", "identifier": "Apache-2.0"})
        );
        assert_eq!(
            License::with_url("MIT", "https://opensource.org/licenses/MIT").to_json(),
            json!({"name": "MIT", "url": "https://opensource.org/licenses/MIT"})
        );
        assert_eq!(License::new("Mine").to_json(), json!({"name": "Mine"}));
    }

    #[test]
    fn writes_a_tag_with_what_it_was_given() {
        let items = Tag::new("items")
            .description("Manage items.")
            .external_docs(ExternalDocs::new("https://example.com/").description("Items docs"));

        assert_eq!(
            items.to_json().to_string(),
            r#"{"name":"items","description":"Manage items.","externalDocs":{"description":"Items docs","url":"https://example.com/"}}"#
        );
        assert_eq!(
            Tag::new("users")
                .external_docs(ExternalDocs::new("https://example.com/"))
                .to_json(),
            json!({"name": "users", "externalDocs": {"url": "https://example.com/"}})
        );
    }
}
