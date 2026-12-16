// ANCHOR: models
use serde::{Deserialize, Serialize};
use thermite::{Model, Patch};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Model)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Draft,
    Published,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: Uuid,
    #[model(pattern = "^[A-Z]{3}-[0-9]{4}$")]
    pub sku: String,
    #[model(min_length = 1, max_length = 100)]
    pub name: String,
    pub description: Option<String>,
    pub status: Status,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
pub struct ItemChange {
    #[serde(default, skip_serializing_if = "Patch::is_missing")]
    #[model(max_length = 300)]
    pub description: Patch<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
}
// ANCHOR_END: models
