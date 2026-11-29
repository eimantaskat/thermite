use std::fmt;

// RFC 3339's grammar, with the reasons speedate gives where pydantic has one
const TOO_SHORT: &str = "input is too short";
const EXTRA_CHARACTERS: &str = "unexpected extra characters at the end of the input";
const UNKNOWN_OFFSET: &str = "the offset `-00:00` stands for an unknown offset";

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
}

impl DateTime {
    pub(super) fn parse(text: &str) -> Parsed<Self> {
        let mut reader = Reader::new(text);
        let date = reader.date()?;
        if !matches!(reader.next_byte(), Some(b'T' | b't')) {
            return Err("invalid datetime separator, expected `T`");
        }
        let time = reader.time()?;
        let offset = reader.offset()?;
        reader.end()?;
        Ok(Self { date, time, offset })
    }

    pub(super) fn has_offset(&self) -> bool {
        self.offset.is_some()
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

    fn end(&self) -> Parsed<()> {
        if self.position >= self.bytes.len() {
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
        self.separator(b':', SEPARATOR)?;
        let second = self.digits(2, "invalid character in second")?;
        let mut microsecond = 0;
        if self.peek() == Some(b'.') {
            self.position += 1;
            microsecond = self.fraction()?;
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
        self.separator(b':', "invalid timezone separator, expected `:`")?;
        let minutes = self.digits(2, "invalid timezone minute")?;
        if hours > 23 {
            return Err("timezone offset must be less than 24 hours");
        }
        if minutes > 59 {
            return Err("invalid timezone minute");
        }
        // RFC 3339 writes an unknown local offset as `-00:00`, which is not UTC
        if sign < 0 && hours == 0 && minutes == 0 {
            return Err(UNKNOWN_OFFSET);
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
    fn reads_times_with_seconds_and_fractions() {
        let cases = [
            ("09:05:00", "09:05:00"),
            ("23:59:59", "23:59:59"),
            ("10:20:30.4", "10:20:30.400000"),
            ("10:20:30.000001", "10:20:30.000001"),
            ("10:20:30.000000", "10:20:30"),
        ];

        for (text, expected) in cases {
            let (time, offset) = Time::parse(text).unwrap();
            assert_eq!((time.to_string(), offset), (expected.to_owned(), None));
        }
        assert_eq!(Time::parse("10:20:00+01:30").unwrap().1, Some(5400));
        assert_eq!(Time::parse("10:20:00-01:30").unwrap().1, Some(-5400));
        assert_eq!(Time::parse("10:20:00z").unwrap().1, Some(0));
    }

    #[test]
    fn refuses_times_outside_rfc_3339() {
        let separator = "invalid time separator, expected `:`";
        let cases = [
            ("10", TOO_SHORT),
            ("10:00", TOO_SHORT),
            ("1a:00:00", "invalid character in hour"),
            ("10-00:00", separator),
            ("10:0a:00", "invalid character in minute"),
            ("10:00-00", separator),
            ("10:00:0a", "invalid character in second"),
            ("10:00:00.", "invalid fractional value"),
            ("10:00:00,5", EXTRA_CHARACTERS),
            (
                "10:00:00.1234567",
                "second fraction value is more than 6 digits long",
            ),
            ("24:00:00", "hour value is outside expected range of 0-23"),
            ("10:60:00", "minute value is outside expected range of 0-59"),
            ("10:00:60", "second value is outside expected range of 0-59"),
            ("10:00:00 pm", EXTRA_CHARACTERS),
            (" 10:00:00", "invalid character in hour"),
            ("10:00:00 ", EXTRA_CHARACTERS),
            ("10:00:00+2", TOO_SHORT),
            ("10:00:00+01", TOO_SHORT),
            ("10:00:00+0100", "invalid timezone separator, expected `:`"),
            ("10:00:00+01:", TOO_SHORT),
            ("10:00:00+a0:00", "invalid timezone hour"),
            ("10:00:00+01:a0", "invalid timezone minute"),
            ("10:00:00+01:60", "invalid timezone minute"),
            (
                "10:00:00+24:00",
                "timezone offset must be less than 24 hours",
            ),
            ("10:00:00Z1", EXTRA_CHARACTERS),
            ("10:00:00-00:00", UNKNOWN_OFFSET),
        ];

        for (text, reason) in cases {
            assert_eq!(Time::parse(text), Err(reason), "{text}");
        }
    }

    #[test]
    fn reads_dates_and_times_as_rfc_3339_writes_them() {
        let cases = [
            (
                "2032-04-23T10:20:30.4+02:30",
                "2032-04-23T10:20:30.400000+02:30",
            ),
            ("2032-04-23t10:20:30z", "2032-04-23T10:20:30Z"),
            ("2032-04-23T10:20:30-05:30", "2032-04-23T10:20:30-05:30"),
            ("2032-04-23T10:20:30+00:00", "2032-04-23T10:20:30Z"),
            ("2032-04-23T10:20:30+23:59", "2032-04-23T10:20:30+23:59"),
            ("2032-04-23T10:20:30-23:59", "2032-04-23T10:20:30-23:59"),
            ("0000-01-01T00:00:00", "0000-01-01T00:00:00"),
            ("9999-12-31T23:59:59.999999Z", "9999-12-31T23:59:59.999999Z"),
            ("2032-04-23T10:20:30", "2032-04-23T10:20:30"),
        ];

        for (text, expected) in cases {
            assert_eq!(
                DateTime::parse(text).unwrap().to_string(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn refuses_dates_and_times_outside_rfc_3339() {
        let separator = "invalid datetime separator, expected `T`";
        let cases = [
            ("2032-04-23", separator),
            ("2032-04-23 10:20:30Z", separator),
            ("2032-04-23_10:20:30Z", separator),
            ("2032-04-23X10:20:30", separator),
            ("2032-04-23T10:20Z", "invalid time separator, expected `:`"),
            ("2032-04-23T10:20:30-01", TOO_SHORT),
            (
                "2032-04-23T10:20:30-0530",
                "invalid timezone separator, expected `:`",
            ),
            ("2032-04-23T10:20:30 +02:00", EXTRA_CHARACTERS),
            ("2032-04-23T10:20:30UTC", EXTRA_CHARACTERS),
            ("2032-04-23T10:20:30-00:00", UNKNOWN_OFFSET),
            (
                "2032-04-23T10:20:60Z",
                "second value is outside expected range of 0-59",
            ),
            ("+2032-04-23T10:20:30Z", "invalid character in year"),
            ("2032-4-23T10:20:30Z", "invalid character in month"),
        ];

        for (text, reason) in cases {
            assert_eq!(DateTime::parse(text), Err(reason), "{text}");
        }
    }

    proptest! {
        #[test]
        fn parsing_any_text_returns_without_panicking(text in ".{0,40}") {
            let _ = Date::parse(&text);
            let _ = Time::parse(&text);
            let _ = DateTime::parse(&text);
        }

        #[test]
        fn any_rfc_3339_date_and_time_reads_back_as_it_was_written(
            date in (0_u32..=9999, 1_u32..=12, 1_u32..=31),
            time in (0_u32..24, 0_u32..60, 0_u32..60, 0_u32..1_000_000),
            offset in proptest::option::of(-1439_i32..=1439),
        ) {
            let (year, month, day) = date;
            let (hour, minute, second, microsecond) = time;
            prop_assume!(day <= days_in_month(year, month));
            let fraction = if microsecond > 0 { format!(".{microsecond:06}") } else { String::new() };
            let offset = match offset {
                None => String::new(),
                Some(0) => "Z".to_owned(),
                Some(minutes) => {
                    let sign = if minutes < 0 { '-' } else { '+' };
                    let minutes = minutes.unsigned_abs();
                    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
                }
            };
            let text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}{offset}");

            prop_assert_eq!(DateTime::parse(&text).map(|parsed| parsed.to_string()), Ok(text));
        }

        #[test]
        fn a_written_date_and_time_reads_back_the_same(text in "[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|1[0-9]|2[0-8])T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](\\.[0-9]{1,6})?(Z|[+-]([01][0-9]|2[0-3]):[0-5][0-9])?") {
            prop_assume!(!text.ends_with("-00:00"));
            let written = DateTime::parse(&text).unwrap().to_string();

            prop_assert_eq!(DateTime::parse(&written).unwrap().to_string(), written);
        }
    }
}
