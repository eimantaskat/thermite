use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::{App, Json, Model, Query, StatusCode, TestClient};
use uuid::Uuid;

use crate::support::TestResult;

#[derive(Serialize, Deserialize, Model)]
struct Booking {
    id: Uuid,
    day: NaiveDate,
    opens: NaiveTime,
    local: NaiveDateTime,
    starts: DateTime<Utc>,
    ends: DateTime<FixedOffset>,
}

async fn book(Json(booking): Json<Booking>) -> Json<Booking> {
    Json(booking)
}

#[tokio::test]
async fn reads_every_form_pydantic_reads_into_chrono_and_uuid_types() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    let booked = client
        .post("/bookings")
        .body(
            json!({
                "id": "{A8098C1A-F86E-11DA-BD1A-00112444BE1E}",
                "day": "2032-04-23",
                "opens": "09:30",
                "local": "2032-04-23 09:30:15.25",
                "starts": 1_700_000_000,
                "ends": "2032-04-23t18:00-0530"
            })
            .to_string(),
        )
        .send()
        .await?;

    assert_eq!(booked.status(), StatusCode::OK);
    assert_eq!(
        booked.json::<Value>()?,
        json!({
            "id": "a8098c1a-f86e-11da-bd1a-00112444be1e",
            "day": "2032-04-23",
            "opens": "09:30:00",
            "local": "2032-04-23T09:30:15.250",
            "starts": "2023-11-14T22:13:20Z",
            "ends": "2032-04-23T18:00:00-05:30"
        })
    );
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
struct Since {
    since: DateTime<Utc>,
}

async fn events(Query(query): Query<Since>) -> String {
    format!("{:?}", query.since)
}

#[tokio::test]
async fn answers_pydantic_errors_for_dates_and_uuids() -> TestResult {
    let app = App::new().get("/events", events)?.post("/bookings", book)?;
    let client = TestClient::start(app).await?;

    let offset = client
        .get("/events?since=2032-04-23T10:20%2B02:00")
        .send()
        .await?;
    let naive = client.get("/events?since=2032-04-23T10:20").send().await?;
    let invalid = client
        .post("/bookings")
        .body(
            json!({
                "id": "a8098c1a",
                "day": "2032-02-30",
                "opens": "9:30",
                "local": "2032-04-23T09:30Z",
                "starts": "soon",
                "ends": true
            })
            .to_string(),
        )
        .send()
        .await?;

    assert_eq!(offset.text()?, "2032-04-23T08:20:00Z");
    assert_eq!(
        naive.json::<Value>()?["detail"][0],
        json!({
            "type": "timezone_aware",
            "loc": ["query", "since"],
            "msg": "Input should have timezone info",
            "input": "2032-04-23T10:20"
        })
    );
    let detail = invalid.json::<Value>()?["detail"].clone();
    let messages: Vec<&Value> = (0..6).map(|index| &detail[index]["msg"]).collect();
    assert_eq!(
        messages,
        [
            "Input should be a valid UUID, invalid length: expected length 32 for simple format, found 8",
            "Input should be a valid date in the format YYYY-MM-DD, day value is outside expected range",
            "Input should be in a valid time format, invalid character in hour",
            "Input should not have timezone info",
            "Input should be a valid datetime or date, invalid character in year",
            "Input should be a valid datetime",
        ]
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn documents_dates_and_uuids_with_their_formats() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    let string =
        |format: &str, title: &str| json!({"format": format, "title": title, "type": "string"});
    assert_eq!(
        document["components"]["schemas"]["Booking"]["properties"],
        json!({
            "id": string("uuid", "Id"),
            "day": string("date", "Day"),
            "opens": string("time", "Opens"),
            "local": string("date-time", "Local"),
            "starts": string("date-time", "Starts"),
            "ends": string("date-time", "Ends")
        })
    );
    client.stop().await;
    Ok(())
}
