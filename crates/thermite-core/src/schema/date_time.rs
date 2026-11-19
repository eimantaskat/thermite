use std::fmt;

// the reasons speedate gives, which pydantic puts in its messages
const TOO_SHORT: &str = "input is too short";
const EXTRA_CHARACTERS: &str = "unexpected extra characters at the end of the input";
const TOO_LARGE: &str = "dates after 9999 are not supported as unix timestamps";
const TOO_SMALL: &str = "dates before 0000 are not supported as unix timestamps";

// pydantic reads a larger timestamp as milliseconds
const LARGEST_IN_SECONDS: f64 = 2e10;
const SECONDS_PER_DAY: i64 = 86_400;
// 0000-01-01T00:00:00 and 9999-12-31T23:59:59, the range four digits of year can write
const FIRST_SECOND: i64 = -62_167_219_200;
const LAST_SECOND: i64 = 253_402_300_799;
#[cfg(test)]
const FIRST_SECOND_AS_FLOAT: f64 = -62_167_219_200.0;
#[cfg(test)]
const LAST_SECOND_AS_FLOAT: f64 = 253_402_300_799.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Date {
    year: u32,
    month: u32,
    day: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Time {
    hour: u32,
    minute: u32,
    second: u32,
    microsecond: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DateTime {
    date: Date,
    time: Time,
    // seconds east of UTC
    offset: Option<i32>,
}

pub(super) type Parsed<T> = Result<T, &'static str>;

impl Date {
    pub(super) fn parse(text: &str) -> Parsed<Self> {
        let mut reader = Reader::new(text);
        let date = reader.date()?;
        reader.end()?;
        Ok(date)
    }
}

impl Time {
    // the offset is returned apart, since a time with one has no type to go to
    pub(super) fn parse(text: &str) -> Parsed<(Self, Option<i32>)> {
        let mut reader = Reader::new(text);
        let time = reader.time()?;
        let offset = reader.offset()?;
        reader.end()?;
        Ok((time, offset))
    }

    const MIDNIGHT: Self = Self {
        hour: 0,
        minute: 0,
        second: 0,
        microsecond: 0,
    };
}

impl DateTime {
    // a date alone is its midnight, as pydantic reads it
    pub(super) fn parse(text: &str) -> Parsed<Self> {
        let mut reader = Reader::new(text);
        let date = reader.date()?;
        if reader.is_done() {
            return Ok(Self {
                date,
                time: Time::MIDNIGHT,
                offset: None,
            });
        }
        if !matches!(reader.next_byte(), Some(b'T' | b't' | b'_' | b' ')) {
            return Err("invalid datetime separator, expected `T`, `t`, `_` or space");
        }
        let time = reader.time()?;
        let offset = reader.offset()?;
        reader.end()?;
        Ok(Self { date, time, offset })
    }

    // text that reads as a number is a timestamp, as pydantic reads it
    pub(super) fn timestamp_text(text: &str) -> Option<f64> {
        text.starts_with(|first: char| first.is_ascii_digit() || first == '-' || first == '+')
            .then(|| text.parse().ok())
            .flatten()
            .filter(|timestamp: &f64| !timestamp.is_nan())
    }

    pub(super) fn from_timestamp(timestamp: f64) -> Parsed<Self> {
        let seconds = if timestamp.abs() > LARGEST_IN_SECONDS {
            timestamp / 1000.0
        } else {
            timestamp
        };
        let whole = seconds.floor();
        // a cast from a float saturates, so one far out of range is still out of range
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (mut whole, microsecond) = (
            whole as i64,
            ((seconds - whole) * 1_000_000.0).round() as u32,
        );
        let microsecond = if microsecond == 1_000_000 {
            whole = whole.saturating_add(1);
            0
        } else {
            microsecond
        };
        if whole > LAST_SECOND {
            return Err(TOO_LARGE);
        }
        if whole < FIRST_SECOND {
            return Err(TOO_SMALL);
        }
        let days = whole.div_euclid(SECONDS_PER_DAY);
        let second_of_day = whole.rem_euclid(SECONDS_PER_DAY);
        let within_day = |value: i64| u32::try_from(value).map_err(|_| TOO_LARGE);
        Ok(Self {
            date: Date::from_days(days)?,
            time: Time {
                hour: within_day(second_of_day / 3600)?,
                minute: within_day(second_of_day / 60 % 60)?,
                second: within_day(second_of_day % 60)?,
                microsecond,
            },
            offset: Some(0),
        })
    }

    pub(super) fn has_offset(&self) -> bool {
        self.offset.is_some()
    }
}

impl Date {
    // Howard Hinnant's civil_from_days, counting days from 1970-01-01
    fn from_days(days: i64) -> Parsed<Self> {
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
        let month = if month_from_march < 10 {
            month_from_march + 3
        } else {
            month_from_march - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        let field = |value: i64| u32::try_from(value).map_err(|_| TOO_SMALL);
        Ok(Self {
            year: field(year)?,
            month: field(month)?,
            day: field(day)?,
        })
    }
}

fn is_leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

struct Reader<'text> {
    bytes: &'text [u8],
    position: usize,
}

impl<'text> Reader<'text> {
    fn new(text: &'text str) -> Self {
        Self {
            bytes: text.as_bytes(),
            position: 0,
        }
    }

    fn is_done(&self) -> bool {
        self.position >= self.bytes.len()
    }

    fn end(&self) -> Parsed<()> {
        if self.is_done() {
            Ok(())
        } else {
            Err(EXTRA_CHARACTERS)
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.peek();
        self.position += 1;
        byte
    }

    fn digits(&mut self, count: usize, invalid: &'static str) -> Parsed<u32> {
        let mut value = 0;
        for _ in 0..count {
            match self.next_byte() {
                Some(byte) if byte.is_ascii_digit() => value = value * 10 + u32::from(byte - b'0'),
                Some(_) => return Err(invalid),
                None => return Err(TOO_SHORT),
            }
        }
        Ok(value)
    }

    fn separator(&mut self, expected: u8, invalid: &'static str) -> Parsed<()> {
        match self.next_byte() {
            Some(byte) if byte == expected => Ok(()),
            Some(_) => Err(invalid),
            None => Err(TOO_SHORT),
        }
    }

    fn date(&mut self) -> Parsed<Date> {
        const SEPARATOR: &str = "invalid date separator, expected `-`";
        let year = self.digits(4, "invalid character in year")?;
        self.separator(b'-', SEPARATOR)?;
        let month = self.digits(2, "invalid character in month")?;
        self.separator(b'-', SEPARATOR)?;
        let day = self.digits(2, "invalid character in day")?;
        if !(1..=12).contains(&month) {
            return Err("month value is outside expected range of 1-12");
        }
        if !(1..=days_in_month(year, month)).contains(&day) {
            return Err("day value is outside expected range");
        }
        Ok(Date { year, month, day })
    }

    fn time(&mut self) -> Parsed<Time> {
        const SEPARATOR: &str = "invalid time separator, expected `:`";
        let hour = self.digits(2, "invalid character in hour")?;
        self.separator(b':', SEPARATOR)?;
        let minute = self.digits(2, "invalid character in minute")?;
        let mut second = 0;
        let mut microsecond = 0;
        if self.peek() == Some(b':') {
            self.position += 1;
            second = self.digits(2, "invalid character in second")?;
            if matches!(self.peek(), Some(b'.' | b',')) {
                self.position += 1;
                microsecond = self.fraction()?;
            }
        }
        if hour > 23 {
            return Err("hour value is outside expected range of 0-23");
        }
        if minute > 59 {
            return Err("minute value is outside expected range of 0-59");
        }
        if second > 59 {
            return Err("second value is outside expected range of 0-59");
        }
        Ok(Time {
            hour,
            minute,
            second,
            microsecond,
        })
    }

    fn fraction(&mut self) -> Parsed<u32> {
        let mut microsecond = 0;
        let mut count = 0;
        while let Some(byte) = self.peek().filter(u8::is_ascii_digit) {
            if count == 6 {
                return Err("second fraction value is more than 6 digits long");
            }
            microsecond = microsecond * 10 + u32::from(byte - b'0');
            count += 1;
            self.position += 1;
        }
        if count == 0 {
            return Err("invalid fractional value");
        }
        Ok(microsecond * 10_u32.pow(6 - count))
    }

    fn offset(&mut self) -> Parsed<Option<i32>> {
        let sign = match self.peek() {
            None => return Ok(None),
            Some(b'Z' | b'z') => {
                self.position += 1;
                return Ok(Some(0));
            }
            Some(b'+') => 1,
            Some(b'-') => -1,
            Some(_) => return Err(EXTRA_CHARACTERS),
        };
        self.position += 1;
        let hours = self.digits(2, "invalid timezone hour")?;
        let has_colon = self.peek() == Some(b':');
        if has_colon {
            self.position += 1;
        }
        let minutes = if self.is_done() && !has_colon {
            0
        } else {
            self.digits(2, "invalid timezone minute")?
        };
        if hours > 23 {
            return Err("timezone offset must be less than 24 hours");
        }
        if minutes > 59 {
            return Err("invalid timezone minute");
        }
        // under a day, so it fits
        let seconds = i32::try_from(hours * 3600 + minutes * 60).map_err(|_| EXTRA_CHARACTERS)?;
        Ok(Some(sign * seconds))
    }
}

impl fmt::Display for Date {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )
    }
}

impl fmt::Display for Time {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            hour,
            minute,
            second,
            microsecond,
        } = self;
        if *microsecond > 0 {
            write!(
                formatter,
                "{hour:02}:{minute:02}:{second:02}.{microsecond:06}"
            )
        } else {
            write!(formatter, "{hour:02}:{minute:02}:{second:02}")
        }
    }
}

// RFC 3339, which chrono's types and every other date crate read
impl fmt::Display for DateTime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}T{}", self.date, self.time)?;
        match self.offset {
            None => Ok(()),
            Some(0) => formatter.write_str("Z"),
            Some(offset) => {
                let sign = if offset < 0 { '-' } else { '+' };
                let minutes = offset.unsigned_abs() / 60;
                write!(formatter, "{sign}{:02}:{:02}", minutes / 60, minutes % 60)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn reads_and_writes_dates() {
        assert_eq!(Date::parse("2024-02-29").unwrap().to_string(), "2024-02-29");
        assert_eq!(Date::parse("0000-01-01").unwrap().to_string(), "0000-01-01");
    }

    #[test]
    fn refuses_dates_with_the_reasons_pydantic_gives() {
        let cases = [
            ("2024-01", TOO_SHORT),
            ("20x4-01-01", "invalid character in year"),
            ("2024/01/01", "invalid date separator, expected `-`"),
            ("2024-0a-01", "invalid character in month"),
            ("2024-01-0a", "invalid character in day"),
            (
                "2024-13-01",
                "month value is outside expected range of 1-12",
            ),
            ("2023-02-29", "day value is outside expected range"),
            ("1900-02-29", "day value is outside expected range"),
            ("2024-04-31", "day value is outside expected range"),
            ("2024-01-00", "day value is outside expected range"),
            ("2024-01-01T00:00", EXTRA_CHARACTERS),
        ];

        for (text, reason) in cases {
            assert_eq!(Date::parse(text), Err(reason), "{text}");
        }
    }

    #[test]
    fn reads_times_with_or_without_seconds_and_fractions() {
        let cases = [
            ("09:05", "09:05:00"),
            ("23:59:59", "23:59:59"),
            ("10:20:30.4", "10:20:30.400000"),
            ("10:20:30,000001", "10:20:30.000001"),
            ("10:20:30.000000", "10:20:30"),
        ];

        for (text, expected) in cases {
            let (time, offset) = Time::parse(text).unwrap();
            assert_eq!((time.to_string(), offset), (expected.to_owned(), None));
        }
        assert_eq!(Time::parse("10:20+01:30").unwrap().1, Some(5400));
    }

    #[test]
    fn refuses_times_with_the_reasons_pydantic_gives() {
        let cases = [
            ("10", TOO_SHORT),
            ("1a:00", "invalid character in hour"),
            ("10-00", "invalid time separator, expected `:`"),
            ("10:0a", "invalid character in minute"),
            ("10:00:0a", "invalid character in second"),
            ("10:00:00.", "invalid fractional value"),
            (
                "10:00:00.1234567",
                "second fraction value is more than 6 digits long",
            ),
            ("24:00", "hour value is outside expected range of 0-23"),
            ("10:60", "minute value is outside expected range of 0-59"),
            ("10:00:60", "second value is outside expected range of 0-59"),
            ("10:00 pm", EXTRA_CHARACTERS),
            ("10:00+2", TOO_SHORT),
            ("10:00+01:", TOO_SHORT),
            ("10:00+a0", "invalid timezone hour"),
            ("10:00+01:a0", "invalid timezone minute"),
            ("10:00+01:60", "invalid timezone minute"),
            ("10:00+24:00", "timezone offset must be less than 24 hours"),
            ("10:00Z1", EXTRA_CHARACTERS),
        ];

        for (text, reason) in cases {
            assert_eq!(Time::parse(text), Err(reason), "{text}");
        }
    }

    #[test]
    fn reads_dates_and_times_with_any_separator_and_offset() {
        let cases = [
            (
                "2032-04-23T10:20:30.4+02:30",
                "2032-04-23T10:20:30.400000+02:30",
            ),
            ("2032-04-23 10:20:30Z", "2032-04-23T10:20:30Z"),
            ("2032-04-23t10:20z", "2032-04-23T10:20:00Z"),
            ("2032-04-23_10:20:30-0530", "2032-04-23T10:20:30-05:30"),
            ("2032-04-23T10:20:30-01", "2032-04-23T10:20:30-01:00"),
            ("2032-04-23T10:20:30+00:00", "2032-04-23T10:20:30Z"),
            ("2032-04-23T10:20:30", "2032-04-23T10:20:30"),
            ("2032-04-23", "2032-04-23T00:00:00"),
        ];

        for (text, expected) in cases {
            assert_eq!(
                DateTime::parse(text).unwrap().to_string(),
                expected,
                "{text}"
            );
        }
        assert_eq!(
            DateTime::parse("2032-04-23X10:20"),
            Err("invalid datetime separator, expected `T`, `t`, `_` or space")
        );
    }

    #[test]
    fn reads_timestamps_in_seconds_or_milliseconds() {
        let cases = [
            (0.0, "1970-01-01T00:00:00Z"),
            (1_700_000_000.0, "2023-11-14T22:13:20Z"),
            (1_700_000_000_123.0, "2023-11-14T22:13:20.123000Z"),
            (-1.5, "1969-12-31T23:59:58.500000Z"),
            (0.999_999_9, "1970-01-01T00:00:01Z"),
            (951_782_400.0, "2000-02-29T00:00:00Z"),
            (LAST_SECOND_AS_FLOAT * 1000.0, "9999-12-31T23:59:59Z"),
            (FIRST_SECOND_AS_FLOAT * 1000.0, "0000-01-01T00:00:00Z"),
        ];

        for (timestamp, expected) in cases {
            assert_eq!(
                DateTime::from_timestamp(timestamp).unwrap().to_string(),
                expected,
                "{timestamp}"
            );
        }
        assert_eq!(DateTime::from_timestamp(1e20), Err(TOO_LARGE));
        assert_eq!(DateTime::from_timestamp(-1e20), Err(TOO_SMALL));
        assert_eq!(DateTime::from_timestamp(f64::INFINITY), Err(TOO_LARGE));
        assert_eq!(DateTime::from_timestamp(f64::NEG_INFINITY), Err(TOO_SMALL));
        assert_eq!(
            DateTime::from_timestamp(LAST_SECOND_AS_FLOAT * 1000.0 + 1000.0),
            Err(TOO_LARGE)
        );
    }

    #[test]
    fn reads_only_numeric_text_as_a_timestamp() {
        assert_eq!(DateTime::timestamp_text("1700000000"), Some(1.7e9));
        assert_eq!(DateTime::timestamp_text("-1.5"), Some(-1.5));
        assert_eq!(DateTime::timestamp_text("inf"), None);
        assert_eq!(DateTime::timestamp_text("-nan"), None);
        assert_eq!(DateTime::timestamp_text("1e999"), Some(f64::INFINITY));
        assert_eq!(DateTime::timestamp_text("2032-04-23"), None);
    }

    proptest! {
        #[test]
        fn a_timestamp_lands_on_the_date_and_time_it_counts_to(seconds in -20_000_000_000_i64..=20_000_000_000) {
            #[allow(clippy::cast_precision_loss)] // the range fits in an f64's 53 bits
            let date_time = DateTime::from_timestamp(seconds as f64).unwrap();
            let Date { year, month, day } = date_time.date;
            // counts the days back from the date, the inverse of from_days
            let year_from_march = i64::from(year) - i64::from(month <= 2);
            let era = year_from_march.div_euclid(400);
            let year_of_era = year_from_march.rem_euclid(400);
            let month_from_march = (i64::from(month) + 9) % 12;
            let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
            let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
            let days = era * 146_097 + day_of_era - 719_468;
            let time = date_time.time;
            let second_of_day = i64::from(time.hour * 3600 + time.minute * 60 + time.second);

            prop_assert_eq!(days * SECONDS_PER_DAY + second_of_day, seconds);
            prop_assert!(day <= days_in_month(year, month));
        }

        #[test]
        fn parsing_any_text_returns_without_panicking(text in ".{0,40}") {
            let _ = Date::parse(&text);
            let _ = Time::parse(&text);
            let _ = DateTime::parse(&text);
        }

        #[test]
        fn a_written_date_and_time_reads_back_the_same(text in "[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|1[0-9]|2[0-8])T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](\\.[0-9]{1,6})?(Z|[+-]([01][0-9]|2[0-3]):[0-5][0-9])?") {
            let written = DateTime::parse(&text).unwrap().to_string();

            prop_assert_eq!(DateTime::parse(&written).unwrap().to_string(), written);
        }
    }
}
