use std::net::SocketAddr;

use bytes::Bytes;
use http::header::RETRY_AFTER;

use super::*;
use crate::connection::Connection;

const SECOND: Duration = Duration::from_secs(1);
const YEAR: Duration = Duration::from_hours(365 * 24);

fn from(client: &str) -> Request {
    let mut request = http::Request::new(Bytes::new());
    let client: SocketAddr = client.parse().unwrap();
    Connection::new(client, "127.0.0.1:80".parse().unwrap()).add_to(&mut request);
    request
}

fn status(limit: &RateLimit, request: &Request) -> Option<StatusCode> {
    limit.refusal(request).map(|response| response.status())
}

fn retry_after(limit: &RateLimit, request: &Request) -> Option<String> {
    let response = limit.refusal(request)?;
    let value = response.headers().get(RETRY_AFTER)?;
    Some(value.to_str().unwrap().to_owned())
}

#[tokio::test(start_paused = true)]
async fn lets_the_burst_through_and_refuses_one_past_it_with_429() {
    let limit = RateLimit::builder(3, Duration::from_secs(60))
        .build()
        .unwrap();
    let client = from("203.0.113.7:4000");

    let at_limit: Vec<Option<StatusCode>> = (0..3).map(|_| status(&limit, &client)).collect();
    let past_limit = limit.refusal(&client).unwrap();

    assert_eq!(at_limit, [None; 3]);
    assert_eq!(past_limit.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(past_limit.headers()[RETRY_AFTER], "20");
    assert_eq!(
        past_limit.body().as_bytes().unwrap(),
        r#"{"detail":"Too Many Requests"}"#
    );
}

#[tokio::test(start_paused = true)]
async fn a_client_past_its_limit_gets_one_more_request_each_interval() {
    let limit = RateLimit::builder(2, 2 * SECOND).build().unwrap();
    let client = from("203.0.113.7:4000");
    limit.refusal(&client);
    limit.refusal(&client);

    tokio::time::advance(Duration::from_millis(999)).await;
    let just_before = status(&limit, &client);
    tokio::time::advance(Duration::from_millis(1)).await;
    let at_interval = status(&limit, &client);
    let after = status(&limit, &client);

    assert_eq!(just_before, Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(at_interval, None);
    assert_eq!(after, Some(StatusCode::TOO_MANY_REQUESTS));
}

#[tokio::test(start_paused = true)]
async fn retry_after_rounds_up_to_whole_seconds_and_is_at_least_one() {
    let limit = RateLimit::builder(1, Duration::from_millis(1500))
        .build()
        .unwrap();
    let client = from("203.0.113.7:4000");
    limit.refusal(&client);

    let first = retry_after(&limit, &client);
    tokio::time::advance(Duration::from_millis(1499)).await;
    let last_millisecond = retry_after(&limit, &client);

    assert_eq!(first.as_deref(), Some("2"));
    assert_eq!(last_millisecond.as_deref(), Some("1"));
}

#[tokio::test(start_paused = true)]
async fn a_smaller_burst_spreads_requests_out() {
    let limit = RateLimit::builder(60, Duration::from_secs(60))
        .burst(2)
        .build()
        .unwrap();
    let client = from("203.0.113.7:4000");

    let statuses: Vec<Option<StatusCode>> = (0..3).map(|_| status(&limit, &client)).collect();

    assert_eq!(statuses, [None, None, Some(StatusCode::TOO_MANY_REQUESTS)]);
    assert_eq!(retry_after(&limit, &client).as_deref(), Some("1"));
}

#[tokio::test(start_paused = true)]
async fn counts_each_client_on_its_own() {
    let limit = RateLimit::builder(1, Duration::from_secs(60))
        .build()
        .unwrap();

    let first = status(&limit, &from("203.0.113.7:4000"));
    let other_client = status(&limit, &from("203.0.113.8:4000"));
    let other_port = status(&limit, &from("203.0.113.7:5000"));

    assert_eq!(first, None);
    assert_eq!(other_client, None);
    assert_eq!(other_port, Some(StatusCode::TOO_MANY_REQUESTS));
}

#[tokio::test(start_paused = true)]
async fn clones_count_together() {
    let limit = RateLimit::builder(1, Duration::from_secs(60))
        .build()
        .unwrap();
    let clone = limit.clone();
    let separate = RateLimit::builder(1, Duration::from_secs(60))
        .build()
        .unwrap();
    let client = from("203.0.113.7:4000");

    limit.refusal(&client);

    assert_eq!(status(&clone, &client), Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(status(&separate, &client), None);
    assert_eq!(clone, limit);
    assert_ne!(separate, limit);
}

#[tokio::test(start_paused = true)]
async fn refuses_a_new_client_with_503_while_the_cap_is_full_and_takes_it_once_one_is_idle() {
    let limit = RateLimit::builder(1, 10 * SECOND)
        .max_clients(2)
        .build()
        .unwrap();
    let at_cap = [
        status(&limit, &from("203.0.113.1:4000")),
        status(&limit, &from("203.0.113.2:4000")),
    ];

    tokio::time::advance(4 * SECOND).await;
    let past_cap = limit.refusal(&from("203.0.113.3:4000")).unwrap();
    let still_full = status(&limit, &from("203.0.113.4:4000"));
    let counted = status(&limit, &from("203.0.113.1:4000"));
    tokio::time::advance(6 * SECOND).await;
    let once_idle = status(&limit, &from("203.0.113.3:4000"));

    assert_eq!(at_cap, [None, None]);
    assert_eq!(past_cap.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(past_cap.headers()[RETRY_AFTER], "6");
    assert_eq!(
        past_cap.body().as_bytes().unwrap(),
        r#"{"detail":"Service Unavailable"}"#
    );
    assert_eq!(still_full, Some(StatusCode::SERVICE_UNAVAILABLE));
    assert_eq!(counted, Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(once_idle, None);
}

#[tokio::test(start_paused = true)]
async fn without_a_cap_takes_every_new_client() {
    let limit = RateLimit::builder(1, 10 * SECOND)
        .max_clients(None)
        .build()
        .unwrap();

    let statuses: Vec<Option<StatusCode>> = (1..=200)
        .map(|host| status(&limit, &from(&format!("203.0.113.{host}:4000"))))
        .collect();

    assert!(statuses.iter().all(Option::is_none));
}

#[tokio::test(start_paused = true)]
async fn a_custom_key_counts_requests_by_what_it_returns() {
    let limit = RateLimit::builder(1, Duration::from_secs(60))
        .key(|request| request.headers().get("x-api-key").map(RateLimitKey::from))
        .build()
        .unwrap();
    let with_key = |key: &'static str, client: &str| {
        let mut request = from(client);
        request
            .headers_mut()
            .insert("x-api-key", HeaderValue::from_static(key));
        request
    };

    let first = status(&limit, &with_key("a", "203.0.113.1:4000"));
    let same_key_elsewhere = status(&limit, &with_key("a", "203.0.113.2:4000"));
    let other_key = status(&limit, &with_key("b", "203.0.113.1:4000"));

    assert_eq!(first, None);
    assert_eq!(same_key_elsewhere, Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(other_key, None);
}

#[tokio::test(start_paused = true)]
async fn a_request_without_a_key_is_refused_with_500() {
    let by_client = RateLimit::builder(1, Duration::from_secs(60))
        .build()
        .unwrap();
    let by_header = RateLimit::builder(1, Duration::from_secs(60))
        .key(|request| request.headers().get("x-api-key").map(RateLimitKey::from))
        .build()
        .unwrap();

    let no_address = status(&by_client, &http::Request::new(Bytes::new()));
    let no_header = status(&by_header, &from("203.0.113.7:4000"));

    assert_eq!(no_address, Some(StatusCode::INTERNAL_SERVER_ERROR));
    assert_eq!(no_header, Some(StatusCode::INTERNAL_SERVER_ERROR));
}

#[test]
fn the_count_is_at_least_one() {
    assert_eq!(
        RateLimit::builder(0, SECOND).build(),
        Err(InvalidRateLimit::ZeroCount)
    );
    assert!(RateLimit::builder(1, SECOND).build().is_ok());
}

#[test]
fn the_period_is_longer_than_zero_and_at_most_365_days() {
    let past_year = YEAR + Duration::from_nanos(1);

    assert_eq!(
        RateLimit::builder(1, Duration::ZERO).build(),
        Err(InvalidRateLimit::PeriodOutOfRange {
            period: Duration::ZERO
        })
    );
    assert!(
        RateLimit::builder(1, Duration::from_nanos(1))
            .build()
            .is_ok()
    );
    assert!(RateLimit::builder(1, YEAR).build().is_ok());
    assert_eq!(
        RateLimit::builder(1, past_year).build(),
        Err(InvalidRateLimit::PeriodOutOfRange { period: past_year })
    );
}

#[test]
fn each_request_takes_at_least_a_nanosecond_of_the_period() {
    let period = Duration::from_nanos(10);

    assert!(RateLimit::builder(10, period).build().is_ok());
    assert_eq!(
        RateLimit::builder(11, period).build(),
        Err(InvalidRateLimit::IntervalTooShort { count: 11, period })
    );
}

#[test]
fn the_burst_is_at_least_one_and_earned_back_within_365_days() {
    assert_eq!(
        RateLimit::builder(1, SECOND).burst(0).build(),
        Err(InvalidRateLimit::ZeroBurst)
    );
    assert!(RateLimit::builder(1, YEAR).burst(1).build().is_ok());
    assert_eq!(
        RateLimit::builder(1, YEAR).burst(2).build(),
        Err(InvalidRateLimit::BurstTooLong {
            burst: 2,
            window: 2 * YEAR
        })
    );
    assert!(RateLimit::builder(2, YEAR).burst(2).build().is_ok());
    assert!(RateLimit::builder(7, YEAR).build().is_ok());
    assert_eq!(
        RateLimit::builder(7, YEAR).burst(8).build(),
        Err(InvalidRateLimit::BurstTooLong {
            burst: 8,
            window: YEAR * 8 / 7
        })
    );
    assert_eq!(
        RateLimit::builder(2, YEAR).burst(3).build(),
        Err(InvalidRateLimit::BurstTooLong {
            burst: 3,
            window: YEAR * 3 / 2
        })
    );
}

#[test]
fn the_cap_counts_at_least_one_client() {
    assert_eq!(
        RateLimit::builder(1, SECOND).max_clients(0).build(),
        Err(InvalidRateLimit::ZeroMaxClients)
    );
    assert!(RateLimit::builder(1, SECOND).max_clients(1).build().is_ok());
}

#[test]
fn errors_say_what_is_wrong() {
    let errors = [
        RateLimit::builder(0, SECOND).build(),
        RateLimit::builder(1, Duration::ZERO).build(),
        RateLimit::builder(2, Duration::from_nanos(1)).build(),
        RateLimit::builder(1, SECOND).burst(0).build(),
        RateLimit::builder(1, YEAR).burst(2).build(),
        RateLimit::builder(1, SECOND).max_clients(0).build(),
    ]
    .map(|result| result.unwrap_err().to_string());

    assert_eq!(
        errors,
        [
            "a rate limit allows at least one request per period",
            "a rate limit's period must be longer than zero and at most 365 days, not 0ns",
            "a rate limit of 2 requests per 1ns gives each request less than a nanosecond",
            "a rate limit's burst is at least one request",
            "a burst of 2 requests takes 63072000s to earn back at this rate, longer than 365 days",
            "a rate limit counts at least one client; None turns the cap off",
        ]
    );
}

#[test]
fn debug_output_shows_the_settings() {
    let builder = RateLimit::builder(10, SECOND).key(|_| None);
    let limit = RateLimit::builder(10, SECOND).burst(3).build().unwrap();

    assert_eq!(
        format!("{builder:?}"),
        "RateLimitBuilder { count: 10, period: 1s, burst: 10, max_clients: Some(100000), key: \"custom\" }"
    );
    assert_eq!(
        format!("{limit:?}"),
        "RateLimit { count: 10, period: 1s, burst: 3, max_clients: Some(100000), key: \"client\" }"
    );
}
