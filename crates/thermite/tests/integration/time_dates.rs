use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::error::Error;

use thermite::{App, Json, Model, Query, StatusCode, TestClient, TestResponse};
use time::{Date, Month, OffsetDateTime, UtcOffset};

use crate::support::TestResult;
#[cfg(feature = "openapi")]
use crate::support::with_docs;

#[derive(Debug, PartialEq, Serialize, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Booking {
    day: Date,
    #[serde(with = "time::serde::rfc3339")]
    starts: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    ends: Option<OffsetDateTime>,
}

async fn book(Json(booking): Json<Booking>) -> Json<Booking> {
    Json(booking)
}

async fn post(client: &TestClient, body: &Value) -> Result<TestResponse, Box<dyn Error>> {
    Ok(client
        .post("/bookings")
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await?)
}

#[tokio::test]
async fn reads_rfc_3339_into_an_offset_date_time_and_a_date_into_a_date() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    let booked = post(
        &client,
        &json!({
            "day": "2024-02-29",
            "starts": "2032-04-23t10:00:00.25+02:00",
            "ends": "2032-04-23T18:00:00z"
        }),
    )
    .await?;

    assert_eq!(booked.status(), StatusCode::OK);
    assert_eq!(
        booked.json::<Value>()?,
        json!({
            "day": "2024-02-29",
            "starts": "2032-04-23T10:00:00.25+02:00",
            "ends": "2032-04-23T18:00:00Z"
        })
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reads_an_optional_date_and_time_left_out_or_null_as_none() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    for body in [
        json!({"day": "2024-02-29", "starts": "2032-04-23T10:00:00Z"}),
        json!({"day": "2024-02-29", "starts": "2032-04-23T10:00:00Z", "ends": null}),
    ] {
        let booked = post(&client, &body).await?;

        assert_eq!(booked.status(), StatusCode::OK, "{body}");
        assert_eq!(booked.json::<Value>()?["ends"], Value::Null, "{body}");
    }
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn accepts_dates_and_times_at_the_limits_and_refuses_them_one_past() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;
    let valid = json!({"day": "2024-02-29", "starts": "2032-04-23T10:00:00Z"});
    let accepted = [
        ("day", "0000-01-01"),
        ("day", "9999-12-31"),
        ("starts", "0000-01-01T00:00:00Z"),
        ("starts", "9999-12-31T23:59:59.999999-23:59"),
        ("starts", "2032-04-23T10:00:00.123456+23:59"),
    ];
    let refused = [
        ("day", "2023-02-29"),
        ("day", "+2024-02-29"),
        ("day", "10000-01-01"),
        ("day", "-0001-01-01"),
        ("starts", "2032-04-23T10:00:00.1234567Z"),
        ("starts", "+10000-01-01T00:00:00Z"),
        ("starts", "2032-04-23T10:00:00-00:00"),
        ("starts", "2032-06-30T23:59:60Z"),
        ("starts", "2032-04-23 10:00:00Z"),
        ("starts", "2032-04-23T10:00:00"),
        ("starts", "2032-04-23T10:00:00+24:00"),
        ("ends", "2032-04-23_10:00:00Z"),
    ];

    for (field, value) in accepted {
        let mut body = valid.clone();
        body[field] = json!(value);

        assert_eq!(
            post(&client, &body).await?.status(),
            StatusCode::OK,
            "{value}"
        );
    }
    for (field, value) in refused {
        let mut body = valid.clone();
        body[field] = json!(value);

        let response = post(&client, &body).await?;

        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{value}"
        );
        assert_eq!(
            response.json::<Value>()?["detail"][0]["loc"],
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
    #[serde(with = "time::serde::rfc3339")]
    since: OffsetDateTime,
}

#[tokio::test]
async fn keeps_a_date_and_time_whose_moment_in_utc_falls_outside_the_years_written() -> TestResult {
    let client = TestClient::start(App::new().post("/bookings", book)?).await?;

    for starts in [
        "9999-12-31T23:59:59.999999-23:59",
        "0000-01-01T00:00:00+23:59",
    ] {
        let booked = post(&client, &json!({"day": "2024-02-29", "starts": starts})).await?;

        assert_eq!(booked.status(), StatusCode::OK, "{starts}");
        assert_eq!(booked.json::<Value>()?["starts"], starts);
    }
    client.stop().await;
    Ok(())
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Window {
    #[serde(default, with = "time::serde::rfc3339::option")]
    until: Option<OffsetDateTime>,
}

#[tokio::test]
async fn reads_an_optional_date_and_time_left_out_of_the_query_as_none() -> TestResult {
    let app = App::new().get("/window", |Query(window): Query<Window>| async move {
        format!("{:?}", window.until.map(OffsetDateTime::year))
    })?;
    let client = TestClient::start(app).await?;

    let left_out = client.get("/window").send().await?;
    let given = client
        .get("/window?until=2032-04-23T10:20:00Z")
        .send()
        .await?;

    assert_eq!(left_out.text()?, "None");
    assert_eq!(given.text()?, "Some(2032)");
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn reads_a_date_and_time_from_the_query() -> TestResult {
    let app = App::new().get("/events", |Query(query): Query<Since>| async move {
        query.since.offset().whole_minutes().to_string()
    })?;
    let client = TestClient::start(app).await?;

    let offset = client
        .get("/events?since=2032-04-23T10:20:00%2B02:00")
        .send()
        .await?;
    let naive = client
        .get("/events?since=2032-04-23T10:20:00")
        .send()
        .await?;

    assert_eq!(offset.text()?, "120");
    assert_eq!(
        naive.json::<Value>()?["detail"][0]["type"],
        "timezone_aware"
    );
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn answers_500_when_a_date_and_time_has_no_rfc_3339_form() -> TestResult {
    let date = Date::from_calendar_date(-1, Month::January, 1)?;
    let early = date.with_hms(0, 0, 0)?.assume_utc();
    let with_seconds = OffsetDateTime::UNIX_EPOCH.to_offset(UtcOffset::from_hms(1, 0, 30)?);
    let app = App::new()
        .get("/early", move || async move {
            Json(Booking {
                day: Date::MIN,
                starts: early,
                ends: None,
            })
        })?
        .get("/seconds", move || async move {
            Json(Booking {
                day: Date::MIN,
                starts: with_seconds,
                ends: None,
            })
        })?;
    let client = TestClient::start(app).await?;

    let early = client.get("/early").send().await?;
    let seconds = client.get("/seconds").send().await?;

    assert_eq!(early.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(seconds.status(), StatusCode::INTERNAL_SERVER_ERROR);
    client.stop().await;
    Ok(())
}

#[tokio::test]
async fn writes_nanoseconds_which_a_request_cannot_send_back() -> TestResult {
    let precise = OffsetDateTime::UNIX_EPOCH.replace_nanosecond(123_456_789)?;
    let app = App::new()
        .get("/precise", move || async move {
            Json(Booking {
                day: Date::MIN,
                starts: precise,
                ends: None,
            })
        })?
        .post("/bookings", book)?;
    let client = TestClient::start(app).await?;

    let written = client.get("/precise").send().await?.json::<Value>()?;
    let sent_back = post(&client, &written).await?;

    assert_eq!(written["starts"], "1970-01-01T00:00:00.123456789Z");
    assert_eq!(sent_back.status(), StatusCode::UNPROCESSABLE_ENTITY);
    client.stop().await;
    Ok(())
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn documents_time_types_as_a_date_and_a_date_and_time() -> TestResult {
    let client = TestClient::start(with_docs(App::new().post("/bookings", book)?)).await?;

    let document: Value = client.get("/openapi.json").send().await?.json()?;

    assert_eq!(
        document["components"]["schemas"]["Booking"]["properties"],
        json!({
            "day": {"format": "date", "title": "Day", "type": "string"},
            "starts": {"format": "date-time", "title": "Starts", "type": "string"},
            "ends": {
                "anyOf": [{"format": "date-time", "type": "string"}, {"type": "null"}],
                "title": "Ends"
            }
        })
    );
    assert_eq!(
        document["components"]["schemas"]["Booking"]["required"],
        json!(["day", "starts"])
    );
    client.stop().await;
    Ok(())
}
