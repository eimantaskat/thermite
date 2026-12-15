// GCRA: a key keeps one time (TAT), when its budget is whole again, in nanoseconds since the limit was built
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Quota {
    // the time one request takes up
    interval: u64,
    // how far ahead of now a key's TAT may run: the burst times the interval
    window: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    // the request goes through and the key's TAT moves to this
    Allowed(u64),
    // the request is refused, and one would go through after this many nanoseconds
    Limited(u64),
}

impl Quota {
    // both checked by the builder: interval at least 1, window at least one interval
    pub(super) fn new(interval: u64, window: u64) -> Self {
        Self { interval, window }
    }

    pub(super) fn interval(self) -> u64 {
        self.interval
    }

    // a new key's first request always goes through, since the window holds at least one interval
    pub(super) fn first(self, now: u64) -> u64 {
        now.saturating_add(self.interval)
    }

    pub(super) fn decide(self, tat: Option<u64>, now: u64) -> Decision {
        let start = tat.map_or(now, |tat| tat.max(now));
        let next = start.saturating_add(self.interval);
        let ahead = next - now;
        if ahead <= self.window {
            Decision::Allowed(next)
        } else {
            Decision::Limited(ahead - self.window)
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const SECOND: u64 = 1_000_000_000;

    fn allowed_in_a_row(quota: Quota, now: u64) -> (u32, Option<u64>, Decision) {
        let mut tat = None;
        let mut allowed = 0;
        loop {
            match quota.decide(tat, now) {
                Decision::Allowed(next) => {
                    tat = Some(next);
                    allowed += 1;
                }
                refused @ Decision::Limited(_) => return (allowed, tat, refused),
            }
        }
    }

    #[test]
    fn allows_the_burst_at_once_and_limits_the_next_request_for_one_interval() {
        let quota = Quota::new(SECOND, 3 * SECOND);

        let (allowed, _, refused) = allowed_in_a_row(quota, 10 * SECOND);

        assert_eq!(allowed, 3);
        assert_eq!(refused, Decision::Limited(SECOND));
    }

    #[test]
    fn lets_one_more_request_through_once_an_interval_has_passed() {
        let quota = Quota::new(SECOND, 2 * SECOND);
        let (_, tat, _) = allowed_in_a_row(quota, 0);

        let just_before = quota.decide(tat, SECOND - 1);
        let at_interval = quota.decide(tat, SECOND);

        assert_eq!(just_before, Decision::Limited(1));
        assert_eq!(at_interval, Decision::Allowed(3 * SECOND));
    }

    #[test]
    fn a_new_keys_first_request_goes_through() {
        let quota = Quota::new(SECOND, SECOND);

        assert_eq!(
            quota.decide(None, 5 * SECOND),
            Decision::Allowed(quota.first(5 * SECOND))
        );
    }

    #[test]
    fn a_time_in_the_past_counts_as_a_new_key() {
        let quota = Quota::new(SECOND, SECOND);

        assert_eq!(
            quota.decide(Some(5 * SECOND), 9 * SECOND),
            quota.decide(None, 9 * SECOND)
        );
    }

    #[test]
    fn a_clock_at_its_end_does_not_overflow() {
        let quota = Quota::new(SECOND, SECOND);

        assert_eq!(
            quota.decide(Some(u64::MAX), u64::MAX),
            Decision::Allowed(u64::MAX)
        );
    }

    proptest! {
        #[test]
        fn never_allows_more_than_the_burst_plus_what_the_time_passed_earns(
            interval in 1..=1_000_u64,
            burst in 1..=20_u64,
            steps in proptest::collection::vec(0..=2_000_u64, 1..200),
        ) {
            let quota = Quota::new(interval, interval * burst);
            let mut tat = None;
            let mut now = 0;
            let mut allowed = 0;
            for step in steps {
                now += step;
                if let Decision::Allowed(next) = quota.decide(tat, now) {
                    tat = Some(next);
                    allowed += 1;
                }
            }
            prop_assert!(allowed <= burst + now / interval);
        }

        #[test]
        fn a_refused_request_goes_through_after_the_wait_it_was_given(
            interval in 1..=1_000_u64,
            burst in 1..=20_u64,
            now in 0..=1_000_000_u64,
        ) {
            let quota = Quota::new(interval, interval * burst);
            let (_, tat, refused) = allowed_in_a_row(quota, now);
            let Decision::Limited(wait) = refused else {
                return Err(TestCaseError::fail("the burst ran out"));
            };
            prop_assert_eq!(quota.decide(tat, now + wait - 1), Decision::Limited(1));
            prop_assert!(matches!(quota.decide(tat, now + wait), Decision::Allowed(_)));
        }
    }
}
