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

    pub(super) fn check(&mut self, quota: Quota, key: Fingerprint, now: u64) -> Outcome {
        if let Some(tat) = self.entries.get_mut(&key) {
            return match quota.decide(Some(*tat), now) {
                Decision::Allowed(next) => {
                    *tat = next;
                    Outcome::Allowed
                }
                Decision::Limited(wait) => Outcome::Limited(wait),
            };
        }
        let limit = self.max_keys.unwrap_or(self.sweep_at);
        if self.entries.len() >= limit && now >= self.next_sweep() {
            self.sweep(now, quota.interval());
        }
        if self.max_keys.is_some_and(|max| self.entries.len() >= max) {
            self.full = true;
            return Outcome::Full(self.next_sweep().saturating_sub(now).max(1));
        }
        self.full = false;
        let next = quota.first(now);
        self.entries.insert(key, next);
        self.idle_from = self.idle_from.min(next);
        Outcome::Allowed
    }

    // whether the last new key was refused for want of room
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
            .map(|number| table.check(one_per_second(), key(number), 0))
            .collect();
        let past_cap = table.check(one_per_second(), key(3), SECOND / 4);

        assert_eq!(at_cap, [Outcome::Allowed; 3]);
        assert_eq!(past_cap, Outcome::Full(3 * SECOND / 4));
        assert!(table.is_full());
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn a_full_table_still_answers_the_keys_it_holds() {
        let mut table = Table::new(Some(1));
        table.check(one_per_second(), key(0), 0);

        assert_eq!(
            table.check(one_per_second(), key(1), SECOND / 2),
            Outcome::Full(SECOND / 2)
        );
        assert_eq!(
            table.check(one_per_second(), key(0), SECOND / 2),
            Outcome::Limited(SECOND / 2)
        );
        assert_eq!(
            table.check(one_per_second(), key(0), SECOND),
            Outcome::Allowed
        );
    }

    #[test]
    fn drops_idle_keys_to_make_room_for_a_new_one() {
        let mut table = Table::new(Some(2));
        table.check(one_per_second(), key(0), 0);
        table.check(one_per_second(), key(1), SECOND / 2);

        let new_key = table.check(one_per_second(), key(2), SECOND);

        assert_eq!(new_key, Outcome::Allowed);
        assert!(!table.is_full());
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn a_full_table_looks_for_idle_keys_again_only_once_one_can_be() {
        let mut table = Table::new(Some(2));
        table.check(one_per_second(), key(0), 0);
        table.check(one_per_second(), key(1), 0);
        // the first key comes back, so at one second only the second is idle
        table.check(one_per_second(), key(0), SECOND);

        let freed = table.check(one_per_second(), key(2), SECOND);
        let rechecked = table.check(one_per_second(), key(3), SECOND + 1);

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
            table.check(one_per_second(), key(number), at);
        }

        let mut outcomes = Vec::new();
        for step in 0..3000 {
            let now = SECOND + u64::try_from(step).unwrap_or_default() * millisecond;
            outcomes.push(table.check(one_per_second(), key(1000 + step), now));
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
            table.check(one_per_second(), key(number), 0);
        }
        table.check(one_per_second(), key(16), SECOND);
        for number in 17..32 {
            table.check(one_per_second(), key(number), SECOND + 1);
        }

        let next = table.check(one_per_second(), key(32), 2 * SECOND);

        assert_eq!(next, Outcome::Allowed);
        assert_eq!(table.sweeps, 2);
    }

    #[test]
    fn a_table_without_a_cap_drops_idle_keys_once_it_grows() {
        let mut table = Table::new(None);
        let floor = u128::try_from(SWEEP_FLOOR).unwrap_or_default();
        for number in 0..floor {
            table.check(one_per_second(), key(number), 0);
        }

        let next = table.check(one_per_second(), key(floor), SECOND);

        assert_eq!(next, Outcome::Allowed);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn a_table_without_a_cap_keeps_growing_while_its_keys_are_active() {
        let mut table = Table::new(None);
        let count = u128::try_from(SWEEP_FLOOR * 3).unwrap_or_default();

        let outcomes: Vec<Outcome> = (0..count)
            .map(|number| table.check(one_per_second(), key(number), 0))
            .collect();

        assert!(outcomes.iter().all(|outcome| *outcome == Outcome::Allowed));
        assert_eq!(table.len(), SWEEP_FLOOR * 3);
    }
}
