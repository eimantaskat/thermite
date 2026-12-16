#![allow(clippy::unwrap_used)]

use serde_json::json;
use shared_models::{Item, ItemChange, Status};
use thermite::{Field, Model, Patch, Schema, ToSchema, UnknownFields};
use time::{Date, Month};
use uuid::Uuid;

#[test]
fn item_declares_each_field_with_its_constraints() {
    assert_eq!(
        Item::fields(),
        vec![
            Field::new("id", Schema::uuid()),
            Field::new("sku", Schema::string().pattern("^[A-Z]{3}-[0-9]{4}$")),
            Field::new("name", Schema::string().min_length(1).max_length(100)),
            Field::new("description", Schema::string()).optional(),
            Field::new("status", Status::schema()),
            Field::new("created_at", Schema::date_time()),
        ]
    );
    assert_eq!(Item::unknown_fields(), UnknownFields::DecoderForbids);
}

#[test]
fn item_schema_is_the_named_model() {
    assert_eq!(
        Item::schema(),
        Schema::model("Item", Item::fields()).unknown_fields(UnknownFields::DecoderForbids)
    );
}

#[test]
fn status_schema_lists_its_serde_names() {
    assert_eq!(
        Status::schema(),
        Schema::enumeration("Status", ["draft", "published"])
    );
}

#[test]
fn item_change_keeps_a_patch_field_missing() {
    assert_eq!(
        ItemChange::fields(),
        vec![
            Field::new("description", Schema::string().max_length(300)).keep_missing(),
            Field::new("status", Status::schema()).optional(),
        ]
    );
}

#[test]
fn item_round_trips_through_json() {
    let item = Item {
        id: Uuid::nil(),
        sku: "ABC-0001".to_owned(),
        name: "Bolt".to_owned(),
        description: None,
        status: Status::Published,
        created_at: Date::from_calendar_date(2026, Month::January, 2)
            .unwrap()
            .with_hms(3, 4, 5)
            .unwrap()
            .assume_utc(),
    };
    let written = serde_json::to_value(&item).unwrap();
    assert_eq!(
        written,
        json!({
            "id": "00000000-0000-0000-0000-000000000000",
            "sku": "ABC-0001",
            "name": "Bolt",
            "description": null,
            "status": "published",
            "created_at": "2026-01-02T03:04:05Z",
        })
    );
    assert_eq!(serde_json::from_value::<Item>(written).unwrap(), item);
}

#[test]
fn item_change_writes_only_the_fields_it_changes() {
    let change = ItemChange {
        description: Patch::Null,
        status: None,
    };
    let written = serde_json::to_value(&change).unwrap();
    assert_eq!(written, json!({"description": null}));
    assert_eq!(
        serde_json::from_value::<ItemChange>(written).unwrap(),
        change
    );
}

#[test]
fn item_change_reads_a_field_left_out_as_missing() {
    let change: ItemChange = serde_json::from_value(json!({"status": "draft"})).unwrap();
    assert_eq!(
        change,
        ItemChange {
            description: Patch::Missing,
            status: Some(Status::Draft),
        }
    );
}
