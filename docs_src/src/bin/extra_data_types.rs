// ANCHOR: imports
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use thermite::{App, Json, Model, Path, RouteError, Server, post, put, routes};
use time::{Date, OffsetDateTime, UtcOffset};
use uuid::Uuid;
// ANCHOR_END: imports

// ANCHOR: schedule
#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct ItemPath {
    item_id: Uuid,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Schedule {
    start_datetime: DateTime<Utc>,
    end_datetime: DateTime<Utc>,
    process_after_seconds: u32,
    repeat_at: Option<NaiveTime>,
}

#[derive(Serialize, Model)]
struct Planned {
    item_id: Uuid,
    start_process: DateTime<Utc>,
    duration_seconds: i64,
    repeat_at: Option<NaiveTime>,
}

#[put("/items/{item_id}")]
async fn schedule_item(
    Path(ItemPath { item_id }): Path<ItemPath>,
    Json(schedule): Json<Schedule>,
) -> Json<Planned> {
    let process_after = TimeDelta::seconds(schedule.process_after_seconds.into());
    let start_process = schedule.start_datetime + process_after;
    let duration = schedule.end_datetime - start_process;
    Json(Planned {
        item_id,
        start_process,
        duration_seconds: duration.num_seconds(),
        repeat_at: schedule.repeat_at,
    })
}
// ANCHOR_END: schedule

// ANCHOR: time
#[derive(Deserialize, Serialize, Model)]
#[serde(deny_unknown_fields)]
struct Reminder {
    due_on: Date,
    #[serde(with = "time::serde::rfc3339")]
    remind_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    snoozed_until: Option<OffsetDateTime>,
}

#[post("/reminders")]
async fn create_reminder(Json(reminder): Json<Reminder>) -> Json<Reminder> {
    Json(Reminder {
        remind_at: reminder.remind_at.to_offset(UtcOffset::UTC),
        ..reminder
    })
}
// ANCHOR_END: time

// ANCHOR: collections
#[derive(Deserialize, Serialize, Model)]
#[serde(deny_unknown_fields)]
struct Image {
    url: String,
    #[model(default)]
    tags: BTreeSet<String>,
    weights: BTreeMap<String, f64>,
}

#[post("/images")]
async fn create_image(Json(image): Json<Image>) -> Json<Image> {
    Json(image)
}
// ANCHOR_END: collections

fn app() -> Result<App, RouteError> {
    App::new().routes(routes![schedule_item, create_reminder, create_image])
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let server = Server::bind("127.0.0.1:8000").await?;
    server.serve(app()?).await?;
    Ok(())
}

// ANCHOR: test
#[cfg(test)]
mod tests {
    use serde_json::json;
    use thermite::{StatusCode, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn plans_an_item_from_its_dates() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let planned = client
            .put("/items/a8098c1a-f86e-11da-bd1a-00112444be1e")
            .json(&json!({
                "start_datetime": "2032-04-23T10:00:00+02:00",
                "end_datetime": "2032-04-23T12:00:00Z",
                "process_after_seconds": 1800,
                "repeat_at": "09:30:00"
            }))
            .send()
            .await?;
        let invalid = client
            .put("/items/42")
            .json(&json!({
                "start_datetime": "2032-04-23T10:00:00",
                "end_datetime": "2032-04-23T12:00:00Z",
                "process_after_seconds": 1800
            }))
            .send()
            .await?;

        assert_eq!(
            planned.json::<Value>()?,
            json!({
                "item_id": "a8098c1a-f86e-11da-bd1a-00112444be1e",
                "start_process": "2032-04-23T08:30:00Z",
                "duration_seconds": 12600,
                "repeat_at": "09:30:00"
            })
        );
        assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let detail = invalid.json::<Value>()?["detail"].clone();
        assert_eq!(detail[0]["type"], "uuid_parsing");
        assert_eq!(detail[1]["type"], "timezone_aware");
        client.stop().await;
        Ok(())
    }
}
// ANCHOR_END: test

// the page shows these answers as they are
#[cfg(test)]
mod shown_tests {
    use serde_json::json;
    use thermite::{DocsPaths, TestClient, Value};

    use super::*;

    #[tokio::test]
    async fn an_invalid_schedule_is_reported_field_by_field() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let invalid: Value = client
            .put("/items/42")
            .json(&json!({
                "start_datetime": "2032-04-23T10:00:00",
                "end_datetime": "tomorrow",
                "process_after_seconds": -1,
                "repeat_at": "9:30"
            }))
            .send()
            .await?
            .json()?;

        assert_eq!(
            invalid,
            json!({"detail": [
                {
                    "type": "uuid_parsing",
                    "loc": ["path", "item_id"],
                    "msg": "Input should be a valid UUID, invalid length: expected length 32 for simple format, found 2",
                    "input": "42",
                    "ctx": {"error": "invalid length: expected length 32 for simple format, found 2"}
                },
                {
                    "type": "timezone_aware",
                    "loc": ["body", "start_datetime"],
                    "msg": "Input should have timezone info",
                    "input": "2032-04-23T10:00:00"
                },
                {
                    "type": "datetime_parsing",
                    "loc": ["body", "end_datetime"],
                    "msg": "Input should be a valid datetime, invalid character in year",
                    "input": "tomorrow",
                    "ctx": {"error": "invalid character in year"}
                },
                {
                    "type": "greater_than_equal",
                    "loc": ["body", "process_after_seconds"],
                    "msg": "Input should be greater than or equal to 0",
                    "input": -1,
                    "ctx": {"ge": 0}
                },
                {
                    "type": "time_parsing",
                    "loc": ["body", "repeat_at"],
                    "msg": "Input should be in a valid time format, invalid character in hour",
                    "input": "9:30",
                    "ctx": {"error": "invalid character in hour"}
                }
            ]})
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_reminder_reads_dates_from_the_time_crate() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let reminder = client
            .post("/reminders")
            .json(&json!({"due_on": "2032-04-23", "remind_at": "2032-04-23T09:00:00+02:00"}))
            .send()
            .await?;
        let openapi: Value = client.get("/openapi.json").send().await?.json()?;

        assert_eq!(
            reminder.text()?,
            r#"{"due_on":"2032-04-23","remind_at":"2032-04-23T07:00:00Z","snoozed_until":null}"#
        );
        assert_eq!(
            openapi["components"]["schemas"]["Reminder"]["properties"],
            json!({
                "due_on": {"format": "date", "title": "Due On", "type": "string"},
                "remind_at": {"format": "date-time", "title": "Remind At", "type": "string"},
                "snoozed_until": {
                    "anyOf": [{"format": "date-time", "type": "string"}, {"type": "null"}],
                    "title": "Snoozed Until"
                }
            })
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_set_drops_repeats_and_a_map_keeps_every_key() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?).await?;

        let image = client
            .post("/images")
            .json(&json!({
                "url": "https://example.com/bolt.png",
                "tags": ["steel", "bolt", "steel"],
                "weights": {"bolt": 0.5, "nut": 2}
            }))
            .send()
            .await?;

        assert_eq!(
            image.text()?,
            r#"{"url":"https://example.com/bolt.png","tags":["bolt","steel"],"weights":{"bolt":0.5,"nut":2.0}}"#
        );
        client.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_docs_give_each_type_its_format() -> Result<(), Box<dyn Error>> {
        let client = TestClient::start(app()?.docs(DocsPaths::new())).await?;

        let openapi: Value = client.get("/openapi.json").send().await?.json()?;
        let schemas = &openapi["components"]["schemas"];

        assert_eq!(
            schemas["Schedule"]["properties"],
            json!({
                "start_datetime": {"format": "date-time", "title": "Start Datetime", "type": "string"},
                "end_datetime": {"format": "date-time", "title": "End Datetime", "type": "string"},
                "process_after_seconds": {
                    "maximum": 4_294_967_295_u32,
                    "minimum": 0,
                    "title": "Process After Seconds",
                    "type": "integer"
                },
                "repeat_at": {
                    "anyOf": [{"format": "time", "type": "string"}, {"type": "null"}],
                    "title": "Repeat At"
                }
            })
        );
        assert_eq!(
            openapi["paths"]["/items/{item_id}"]["put"]["parameters"][0]["schema"],
            json!({"format": "uuid", "title": "Item Id", "type": "string"})
        );
        assert_eq!(
            schemas["Image"]["properties"]["tags"],
            json!({
                "default": [],
                "items": {"type": "string"},
                "title": "Tags",
                "type": "array",
                "uniqueItems": true
            })
        );
        assert_eq!(
            schemas["Image"]["properties"]["weights"],
            json!({"additionalProperties": {"type": "number"}, "title": "Weights", "type": "object"})
        );
        client.stop().await;
        Ok(())
    }
}
