use thermite_core::Schema;
use time::Date;

use super::ToSchema;

// time's human-readable serde format for a `Date` is `YYYY-MM-DD`, which the `time` feature turns on
impl ToSchema for Date {
    fn schema() -> Schema {
        Schema::date()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};
    use time::format_description::well_known::Rfc3339;
    use time::{Month, OffsetDateTime};

    use super::*;

    #[test]
    fn maps_a_date_to_its_schema() {
        assert_eq!(Date::schema(), Schema::date());
    }

    #[test]
    fn reads_and_writes_a_date_as_its_schema_does() {
        let date = Date::from_calendar_date(2024, Month::February, 29).unwrap();

        assert_eq!(serde_json::to_value(date).unwrap(), json!("2024-02-29"));
        assert_eq!(
            serde_json::from_value::<Date>(Value::from("0000-01-01")).unwrap(),
            Date::from_calendar_date(0, Month::January, 1).unwrap()
        );
        assert_eq!(
            serde_json::from_value::<Date>(Value::from("9999-12-31")).unwrap(),
            Date::from_calendar_date(9999, Month::December, 31).unwrap()
        );
    }

    fn days_in_month(year: i32, month: u8) -> u8 {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    #[test]
    fn still_reads_a_date_written_as_a_year_and_a_day_of_the_year() {
        assert_eq!(
            serde_json::from_value::<Date>(json!([2032, 114])).unwrap(),
            Date::from_calendar_date(2032, Month::April, 23).unwrap()
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        // validation writes every accepted date and time in this form before serde reads it
        #[test]
        fn rfc_3339_reads_each_date_and_time_as_validation_writes_it(
            date in (0_i32..=9999, 1_u8..=12, 1_u8..=31),
            time in (0_u8..24, 0_u8..60, 0_u8..60, 0_u32..1_000_000),
            offset in -1439_i32..=1439,
        ) {
            let (year, month, day) = date;
            prop_assume!(day <= days_in_month(year, month));
            let (hour, minute, second, microsecond) = time;
            let fraction = if microsecond > 0 { format!(".{microsecond:06}") } else { String::new() };
            let offset_text = match offset {
                0 => "Z".to_owned(),
                minutes => {
                    let sign = if minutes < 0 { '-' } else { '+' };
                    let minutes = minutes.unsigned_abs();
                    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
                }
            };
            let text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}{offset_text}");

            let parsed = OffsetDateTime::parse(&text, &Rfc3339).unwrap();

            prop_assert_eq!(
                (parsed.year(), u8::from(parsed.month()), parsed.day()),
                (year, month, day)
            );
            prop_assert_eq!(
                (parsed.hour(), parsed.minute(), parsed.second(), parsed.microsecond()),
                (hour, minute, second, microsecond)
            );
            prop_assert_eq!(parsed.offset().whole_seconds(), offset * 60);
        }
    }
}
