use std::collections::HashMap;

use super::gcra::{Decision, Quota};
use super::key::Fingerprint;

// below this many keys a table without a cap doesn't look for idle ones
const SWEEP_FLOOR: usize = 1024;
// a sweep freeing less than this share of the table is worth repeating only after a pause
const PRODUCTIVE_SHARE: usize = 16;
// the pause after such a sweep: the interval, at least 100 ms and at most 1 s
const SHORTEST_PAUSE: u64 = 100_000_000;
const LONGEST_PAUSE: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Allowed,
    // the key is past its limit; one request would go through after this many nanoseconds
    Limited(u64),
    // a new key finds the table full of active keys; the table looks again after this many nanoseconds
    Full(u64),
}

// the keys seen recently, each with the time its budget is whole again; a key past that time is idle
#[derive(Debug)]
pub(super) struct Table {
    entries: HashMap<Fingerprint, u64>,
    max_keys: Option<usize>,
    // no key is idle before this, so looking for idle keys earlier finds none
    idle_from: u64,
    // a sweep that freed little holds the next one off until this, bounding the time spent sweeping
    paused_until: u64,
    // the length that next has the table look for idle keys, when it has no cap
    sweep_at: usize,
    full: bool,
    #[cfg(test)]
    sweeps: usize,
}

impl Table {
    pub(super) fn new(max_keys: Option<usize>) -> Self {
        Self {
            entries: HashMap::new(),
            max_keys,
            idle_from: u64::MAX,
            paused_until: 0,
            sweep_at: SWEEP_FLOOR,
            full: false,
            #[cfg(test)]
            sweeps: 0,
        }
    }

    // counts one request of the key; a refused one counts nothing
    pub(super) fn charge(&mut self, quota: Quota, key: Fingerprint, now: u64) -> Outcome {
        if let Some(tat) = self.entries.get_mut(&key) {
            return match quota.decide(Some(*tat), now) {
                Decision::Allowed(next) => {
                    *tat = next;
                    Outcome::Allowed
                }
                Decision::Limited(wait) => Outcome::Limited(wait),
            };
        }
        if let Some(wait) = self.make_room(quota, now) {
            return Outcome::Full(wait);
        }
        let next = quota.first(now);
        self.entries.insert(key, next);
        self.idle_from = self.idle_from.min(next);
        Outcome::Allowed
    }

    // what charging the key would answer, counting nothing and adding no key
    pub(super) fn check(&mut self, quota: Quota, key: Fingerprint, now: u64) -> Outcome {
        if let Some(tat) = self.entries.get(&key) {
            return match quota.decide(Some(*tat), now) {
                Decision::Allowed(_) => Outcome::Allowed,
                Decision::Limited(wait) => Outcome::Limited(wait),
            };
        }
        match self.make_room(quota, now) {
            Some(wait) => Outcome::Full(wait),
            None => Outcome::Allowed,
        }
    }

    // gives back what is left of a charge that counted the key until `counted_until`: charges are
    // earned back oldest first, so that is at most one interval and nothing once that time is past
    pub(super) fn refund(&mut self, quota: Quota, key: Fingerprint, counted_until: u64, now: u64) {
        if now >= counted_until {
            return;
        }
        let Some(tat) = self.entries.get_mut(&key) else {
            return;
        };
        let left = quota.interval().min(counted_until - now);
        let earlier = tat.saturating_sub(left);
        if earlier <= now {
            self.entries.remove(&key);
        } else {
            *tat = earlier;
            self.idle_from = self.idle_from.min(earlier);
        }
    }

    // the time the key's budget is whole again, if the table counts it
    pub(super) fn counted_until(&self, key: Fingerprint) -> Option<u64> {
        self.entries.get(&key).copied()
    }

    // whether a new key finds room, after dropping idle keys if that is due; Some is the wait while full
    fn make_room(&mut self, quota: Quota, now: u64) -> Option<u64> {
        let limit = self.max_keys.unwrap_or(self.sweep_at);
        if self.entries.len() >= limit && now >= self.next_sweep() {
            self.sweep(now, quota.interval());
        }
        self.full = self.max_keys.is_some_and(|max| self.entries.len() >= max);
        self.full
            .then(|| self.next_sweep().saturating_sub(now).max(1))
    }

    // whether the last new key charged or checked found no room
    pub(super) fn is_full(&self) -> bool {
        self.full
    }

    // the earliest time a sweep can free a key and is allowed to run
    fn next_sweep(&self) -> u64 {
        self.idle_from.max(self.paused_until)
    }

    // a sweep is O(n), so one runs only when it frees a sixteenth of the table, which pays for
    // it over the keys it lets in, or else at most once per pause, which bounds the rest
    fn sweep(&mut self, now: u64, interval: u64) {
        let before = self.entries.len();
        self.entries.retain(|_, tat| *tat > now);
        let freed = before - self.entries.len();
        self.idle_from = self.entries.values().copied().min().unwrap_or(u64::MAX);
        self.sweep_at = (self.entries.len() * 2).max(SWEEP_FLOOR);
        let size = self.max_keys.unwrap_or(before);
        self.paused_until = if freed * PRODUCTIVE_SHARE < size {
            now.saturating_add(interval.clamp(SHORTEST_PAUSE, LONGEST_PAUSE))
        } else {
            0
        };
        #[cfg(test)]
        {
            self.sweeps += 1;
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1_000_000_000;

    fn one_per_second() -> Quota {
        Quota::new(SECOND, SECOND)
    }

    fn key(number: u128) -> Fingerprint {
        Fingerprint::from_raw(number)
    }

    #[test]
    fn takes_new_keys_up_to_the_cap_and_refuses_the_next_while_all_are_active() {
        let mut table = Table::new(Some(3));

        let at_cap: Vec<Outcome> = (0..3)
            .map(|number| table.charge(one_per_second(), key(number), 0))
            .collect();
        let past_cap = table.charge(one_per_second(), key(3), SECOND / 4);

        assert_eq!(at_cap, [Outcome::Allowed; 3]);
        assert_eq!(past_cap, Outcome::Full(3 * SECOND / 4));
        assert!(table.is_full());
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn a_full_table_still_answers_the_keys_it_holds() {
        let mut table = Table::new(Some(1));
        table.charge(one_per_second(), key(0), 0);

        assert_eq!(
            table.charge(one_per_second(), key(1), SECOND / 2),
            Outcome::Full(SECOND / 2)
        );
        assert_eq!(
            table.charge(one_per_second(), key(0), SECOND / 2),
            Outcome::Limited(SECOND / 2)
        );
        assert_eq!(
            table.charge(one_per_second(), key(0), SECOND),
            Outcome::Allowed
        );
    }

    #[test]
    fn drops_idle_keys_to_make_room_for_a_new_one() {
        let mut table = Table::new(Some(2));
        table.charge(one_per_second(), key(0), 0);
        table.charge(one_per_second(), key(1), SECOND / 2);

        let new_key = table.charge(one_per_second(), key(2), SECOND);

        assert_eq!(new_key, Outcome::Allowed);
        assert!(!table.is_full());
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn a_full_table_looks_for_idle_keys_again_only_once_one_can_be() {
        let mut table = Table::new(Some(2));
        table.charge(one_per_second(), key(0), 0);
        table.charge(one_per_second(), key(1), 0);
        // the first key comes back, so at one second only the second is idle
        table.charge(one_per_second(), key(0), SECOND);

        let freed = table.charge(one_per_second(), key(2), SECOND);
        let rechecked = table.charge(one_per_second(), key(3), SECOND + 1);

        assert_eq!(freed, Outcome::Allowed);
        assert_eq!(rechecked, Outcome::Full(SECOND - 1));
    }

    #[test]
    fn a_sweep_freeing_little_holds_the_next_one_off_under_steady_churn() {
        let mut table = Table::new(Some(1000));
        let millisecond = SECOND / 1000;
        // one key goes idle each millisecond from one second on
        for number in 0..1000 {
            let at = u64::try_from(number).unwrap_or_default() * millisecond;
            table.charge(one_per_second(), key(number), at);
        }

        let mut outcomes = Vec::new();
        for step in 0..3000 {
            let now = SECOND + u64::try_from(step).unwrap_or_default() * millisecond;
            outcomes.push(table.charge(one_per_second(), key(1000 + step), now));
        }

        // the first sweep frees one key and pauses a second, the next frees about a thousand
        assert!(table.sweeps <= 4, "{} sweeps", table.sweeps);
        assert_eq!(outcomes[0], Outcome::Allowed);
        assert_eq!(outcomes[1], Outcome::Full(SECOND - millisecond));
        assert!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == Outcome::Allowed)
                .count()
                > 1000
        );
    }

    #[test]
    fn a_productive_sweep_doesnt_hold_the_next_one_off() {
        let mut table = Table::new(Some(16));
        for number in 0..16 {
            table.charge(one_per_second(), key(number), 0);
        }
        table.charge(one_per_second(), key(16), SECOND);
        for number in 17..32 {
            table.charge(one_per_second(), key(number), SECOND + 1);
        }

        let next = table.charge(one_per_second(), key(32), 2 * SECOND);

        assert_eq!(next, Outcome::Allowed);
        assert_eq!(table.sweeps, 2);
    }

    #[test]
    fn a_table_without_a_cap_drops_idle_keys_once_it_grows() {
        let mut table = Table::new(None);
        let floor = u128::try_from(SWEEP_FLOOR).unwrap_or_default();
        for number in 0..floor {
            table.charge(one_per_second(), key(number), 0);
        }

        let next = table.charge(one_per_second(), key(floor), SECOND);

        assert_eq!(next, Outcome::Allowed);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_table_without_a_cap_keeps_growing_while_its_keys_are_active() {
        let mut table = Table::new(None);
        let count = u128::try_from(SWEEP_FLOOR * 3).unwrap_or_default();

        let outcomes: Vec<Outcome> = (0..count)
            .map(|number| table.charge(one_per_second(), key(number), 0))
            .collect();

        assert!(outcomes.iter().all(|outcome| *outcome == Outcome::Allowed));
        assert_eq!(table.len(), SWEEP_FLOOR * 3);
    }

    fn three_per_three_seconds() -> Quota {
        Quota::new(SECOND, 3 * SECOND)
    }

    #[test]
    fn checking_a_key_counts_nothing_and_adds_no_entry() {
        let mut table = Table::new(Some(2));
        table.charge(three_per_three_seconds(), key(0), 0);

        let unknown = table.check(three_per_three_seconds(), key(1), 0);
        let known = table.check(three_per_three_seconds(), key(0), 0);

        assert_eq!(unknown, Outcome::Allowed);
        assert_eq!(known, Outcome::Allowed);
        assert_eq!(table.len(), 1);
        assert_eq!(table.entries[&key(0)], SECOND);
    }

    #[test]
    fn checking_a_key_past_its_limit_answers_the_wait_a_charge_would() {
        let mut table = Table::new(None);
        for _ in 0..3 {
            table.charge(three_per_three_seconds(), key(0), 0);
        }

        let checked = table.check(three_per_three_seconds(), key(0), SECOND / 4);
        let charged = table.charge(three_per_three_seconds(), key(0), SECOND / 4);

        assert_eq!(checked, Outcome::Limited(3 * SECOND / 4));
        assert_eq!(charged, checked);
    }

    #[test]
    fn checking_a_new_key_while_full_answers_full_and_drops_idle_keys_when_due() {
        let mut table = Table::new(Some(1));
        table.charge(one_per_second(), key(0), 0);

        let while_active = table.check(one_per_second(), key(1), SECOND / 2);
        let full_while_active = table.is_full();
        let once_idle = table.check(one_per_second(), key(1), SECOND);

        assert_eq!(while_active, Outcome::Full(SECOND / 2));
        assert!(full_while_active);
        assert_eq!(once_idle, Outcome::Allowed);
        assert!(!table.is_full());
        assert_eq!(table.len(), 0);
    }

    // charges the key, which must be allowed, and returns the time this charge counted it until
    fn charged(table: &mut Table, quota: Quota, number: u128, now: u64) -> u64 {
        assert_eq!(table.charge(quota, key(number), now), Outcome::Allowed);
        table.counted_until(key(number)).unwrap_or_default()
    }

    #[test]
    fn a_refund_at_the_limit_gives_back_one_request() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, 0);
        let last = charged(&mut table, quota, 0, 0);

        table.refund(quota, key(0), last, 0);
        let one_more = table.charge(quota, key(0), 0);
        let past_it = table.charge(quota, key(0), 0);

        assert_eq!(one_more, Outcome::Allowed);
        assert_eq!(past_it, Outcome::Limited(SECOND));
    }

    #[test]
    fn a_refund_never_gives_back_more_than_the_whole_burst() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        let only = charged(&mut table, quota, 0, 0);

        table.refund(quota, key(0), only, 0);
        let burst: Vec<Outcome> = (0..4).map(|_| table.charge(quota, key(0), 0)).collect();

        assert_eq!(
            burst,
            [
                Outcome::Allowed,
                Outcome::Allowed,
                Outcome::Allowed,
                Outcome::Limited(SECOND)
            ]
        );
    }

    #[test]
    fn a_refund_after_part_of_a_charge_is_earned_back_gives_back_only_the_rest() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        let first = charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, 0);

        table.refund(quota, key(0), first, SECOND / 2);
        let still_counted = table.counted_until(key(0));
        let one_more = table.charge(quota, key(0), SECOND / 2);
        let past_it = table.charge(quota, key(0), SECOND / 2);

        assert_eq!(still_counted, Some(5 * SECOND / 2));
        assert_eq!(one_more, Outcome::Allowed);
        assert_eq!(past_it, Outcome::Limited(SECOND));
    }

    #[test]
    fn a_refund_never_gives_back_a_later_charge() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        let first = charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, 0);

        table.refund(quota, key(0), first, SECOND / 2);

        // the second charge is still counted whole: one interval from now
        assert_eq!(table.counted_until(key(0)), Some(3 * SECOND / 2));
    }

    #[test]
    fn a_late_refund_changes_nothing() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        let earned_back = charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, SECOND);
        table.refund(quota, key(0), earned_back, SECOND);
        let after_its_time = table.counted_until(key(0));
        let dropped = charged(&mut table, quota, 1, 0);
        // the second key is dropped once idle and counted afresh
        table.sweep(5 * SECOND, SECOND);
        charged(&mut table, quota, 1, 5 * SECOND);

        table.refund(quota, key(1), dropped, 5 * SECOND);
        table.refund(quota, key(2), 6 * SECOND, 5 * SECOND);

        assert_eq!(after_its_time, Some(2 * SECOND));
        assert_eq!(table.counted_until(key(1)), Some(6 * SECOND));
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_refund_dropping_a_key_from_a_full_table_lets_a_new_key_in() {
        let quota = one_per_second();
        let mut table = Table::new(Some(1));
        let only = charged(&mut table, quota, 0, 0);
        let while_full = table.charge(quota, key(1), 0);

        table.refund(quota, key(0), only, 0);
        let after_refund = table.charge(quota, key(1), 0);

        assert_eq!(while_full, Outcome::Full(SECOND));
        assert_eq!(after_refund, Outcome::Allowed);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_refund_moves_the_time_the_table_may_next_drop_a_key_earlier() {
        let quota = three_per_three_seconds();
        let mut table = Table::new(None);
        charged(&mut table, quota, 0, 0);
        charged(&mut table, quota, 0, 0);
        let last = charged(&mut table, quota, 0, 0);
        table.sweep(0, SECOND);

        table.refund(quota, key(0), last, 0);

        assert_eq!(table.idle_from, 2 * SECOND);
    }

    #[derive(Debug, Clone)]
    enum Step {
        Charge,
        // refunds the receipt at this index of those held, if there is one
        Refund(usize),
        Advance(u64),
    }

    fn steps() -> impl proptest::strategy::Strategy<Value = Vec<Step>> {
        use proptest::prelude::*;

        proptest::collection::vec(
            prop_oneof![
                Just(Step::Charge),
                (0..8_usize).prop_map(Step::Refund),
                (0..2_000_u64).prop_map(Step::Advance),
            ],
            1..300,
        )
    }

    proptest::proptest! {
        #[test]
        fn never_allows_more_than_the_burst_plus_what_time_and_refunds_give_back(
            interval in 1..=1_000_u64,
            burst in 1..=10_u64,
            steps in steps(),
        ) {
            let quota = Quota::new(interval, interval * burst);
            let mut table = Table::new(None);
            let mut held = Vec::new();
            let (mut now, mut allowed, mut refunds) = (0, 0, 0);
            for step in steps {
                match step {
                    Step::Charge => {
                        if table.charge(quota, key(0), now) == Outcome::Allowed {
                            allowed += 1;
                            held.push(table.counted_until(key(0)).unwrap_or_default());
                        }
                    }
                    Step::Refund(index) if index < held.len() => {
                        let counted_until = held.swap_remove(index);
                        if now < counted_until {
                            refunds += 1;
                        }
                        table.refund(quota, key(0), counted_until, now);
                    }
                    Step::Refund(_) => {}
                    Step::Advance(by) => now += by,
                }
                proptest::prop_assert!(allowed <= burst + now / interval + refunds);
            }
        }
    }
}
