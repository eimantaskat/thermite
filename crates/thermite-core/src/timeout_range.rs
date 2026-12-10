use std::time::Duration;

// a zero timeout passes before anything can arrive, so it would refuse everything
pub(crate) const SHORTEST_TIMEOUT: Duration = Duration::from_nanos(1);
// a deadline is the current time plus the timeout, which overflows the clock far enough out
pub(crate) const LONGEST_TIMEOUT: Duration = Duration::from_hours(365 * 24);
