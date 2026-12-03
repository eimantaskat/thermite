use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thermite::{App, Json, Model, Query, StatusCode, TestClient};
use uuid::Uuid;

use crate::support::TestResult;
#[cfg(feature = "openapi")]
use crate::support::with_docs;

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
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
async fn reads_rfc_3339_dates_and_any_uuid_form_into_chrono_and_uuid_types() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    let booked = client
        .post("/bookings")
        .header("content-type", "application/json")
        .body(
            json!({
                "id": "{A8098C1A-F86E-11DA-BD1A-00112444BE1E}",
                "day": "2032-04-23",
                "opens": "09:30:00",
                "local": "2032-04-23T09:30:15.25",
                "starts": "2032-04-23T10:00:00+02:00",
                "ends": "2032-04-23t18:00:00-05:30"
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
            "starts": "2032-04-23T08:00:00Z",
            "ends": "2032-04-23T18:00:00-05:30"
        })
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn refuses_dates_chrono_reads_but_rfc_3339_does_not() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;
    let valid = json!({
        "id": "a8098c1a-f86e-11da-bd1a-00112444be1e",
        "day": "2032-04-23",
        "opens": "09:30:00",
        "local": "2032-04-23T09:30:15",
        "starts": "2032-04-23T10:00:00Z",
        "ends": "2032-04-23T18:00:00-05:30"
    });
    let cases = [
        ("day", json!(" 2032-04-23")),
        ("day", json!("2032-4-23")),
        ("opens", json!("09:30")),
        ("opens", json!("9:30:00")),
        ("opens", json!("23:59:60")),
        ("local", json!("2032-04-23 09:30:15")),
        ("starts", json!("2032-04-23T10:00:00UTC")),
        ("starts", json!("2032-04-23 10:00:00Z")),
        ("starts", json!("+2032-04-23T10:00:00Z")),
        ("ends", json!("2032-04-23T18:00:00+0530")),
        ("ends", json!("2032-04-23T18:00:00-00:00")),
        ("starts", json!("2032-04-23T10:00:00-00:00")),
        ("ends", json!("2032-04-23T18:00:00 -05:30")),
    ];

    let accepted = client
        .post("/bookings")
        .header("content-type", "application/json")
        .body(valid.to_string())
        .send()
        .await?;
    assert_eq!(accepted.status(), StatusCode::OK);
    for (field, value) in cases {
        let mut booking = valid.clone();
        booking[field] = value.clone();

        let refused = client
            .post("/bookings")
            .header("content-type", "application/json")
            .body(booking.to_string())
            .send()
            .await?;

        assert_eq!(
            refused.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}: {value}"
        );
        assert_eq!(
            refused.json::<Value>()?["detail"][0]["loc"],
            json!(["body", field]),
            "{value}"
        );
    }
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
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
        .get("/events?since=2032-04-23T10:20:00%2B02:00")
        .send()
        .await?;
    let naive = client
        .get("/events?since=2032-04-23T10:20:00")
        .send()
        .await?;
    let invalid = client
        .post("/bookings")
        .header("content-type", "application/json")
        .body(
            json!({
                "id": "a8098c1a",
                "day": "2032-02-30",
                "opens": "9:30",
                "local": "2032-04-23T09:30:00Z",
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
            "input": "2032-04-23T10:20:00"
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
            "Input should be a valid datetime, invalid character in year",
            "Input should be a valid datetime",
        ]
    );
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_dates_and_uuids_with_their_formats() -> TestResult {
    let client = TestClient::start(with_docs(App::new().post("/bookings", book)?)).await?;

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

#[derive(Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Tagged {
    id: Uuid,
}

#[tokio::test]
async fn reads_a_uuid_alike_through_serde_and_through_validation() -> TestResult {
    let app = App::new()
        .post("/tagged", |Json(tagged): Json<Tagged>| async move {
            Json(tagged)
        })?
        .get("/tagged", |Query(tagged): Query<Tagged>| async move {
            Json(tagged)
        })?;
    let client = TestClient::start(app).await?;
    let forms = [
        ("a8098c1a-f86e-11da-bd1a-00112444be1e", true),
        ("A8098C1AF86E11DABD1A00112444BE1E", true),
        ("{a8098c1a-f86e-11da-bd1a-00112444be1e}", true),
        ("urn:uuid:a8098c1a-f86e-11da-bd1a-00112444be1e", true),
        ("URN:UUID:a8098c1a-f86e-11da-bd1a-00112444be1e", true),
        ("a8098c1a", false),
        ("urn:a8098c1a-f86e-11da-bd1a-00112444be1e", false),
        (" a8098c1a-f86e-11da-bd1a-00112444be1e", false),
    ];

    for (form, valid) in forms {
        let decoded = client
            .post("/tagged")
            .header("content-type", "application/json")
            .body(json!({ "id": form }).to_string())
            .send()
            .await?;
        let encoded = form
            .replace(' ', "%20")
            .replace('{', "%7B")
            .replace('}', "%7D");
        let validated = client.get(format!("/tagged?id={encoded}")).send().await?;

        let expected = if valid {
            StatusCode::OK
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        assert_eq!(decoded.status(), expected, "{form}");
        assert_eq!(validated.status(), expected, "{form}");
        if valid {
            assert_eq!(decoded.text()?, validated.text()?, "{form}");
        }
    }
    client.stop().await;
    Ok(())
}
