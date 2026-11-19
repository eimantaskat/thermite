use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use thermite_core::Schema;

use super::ToSchema;

impl ToSchema for NaiveDate {
    fn schema() -> Schema {
        Schema::date()
    }
}

impl ToSchema for NaiveTime {
    fn schema() -> Schema {
        Schema::time()
    }
}

impl ToSchema for NaiveDateTime {
    fn schema() -> Schema {
        Schema::naive_date_time()
    }
}

// chrono reads any of them from text with an offset, which it converts to the zone
impl<Zone: TimeZone> ToSchema for DateTime<Zone> {
    fn schema() -> Schema {
        Schema::date_time()
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};

    use super::*;

    #[test]
    fn maps_chrono_types_to_dates_and_times() {
        assert_eq!(NaiveDate::schema(), Schema::date());
        assert_eq!(NaiveTime::schema(), Schema::time());
        assert_eq!(NaiveDateTime::schema(), Schema::naive_date_time());
        assert_eq!(DateTime::<Utc>::schema(), Schema::date_time());
        assert_eq!(DateTime::<FixedOffset>::schema(), Schema::date_time());
    }
}
