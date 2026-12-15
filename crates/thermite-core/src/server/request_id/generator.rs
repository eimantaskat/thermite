use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};

// a keyed hash of a counter: unique with overwhelming probability, the keys being random for each
// process and the counter never repeating within one, and the hash keeps the count from showing
#[derive(Debug)]
pub(super) struct Generator {
    keys: RandomState,
    count: AtomicU64,
}

impl Generator {
    pub(super) fn new() -> Self {
        Self {
            keys: RandomState::new(),
            count: AtomicU64::new(0),
        }
    }

    pub(super) fn next(&self) -> String {
        let count = self.count.fetch_add(1, Ordering::Relaxed);
        let high = self.keys.hash_one((count, 0_u8));
        let low = self.keys.hash_one((count, 1_u8));
        uuid_v4((u128::from(high) << 64) | u128::from(low))
    }
}

// the version nibble set to 4 and the variant bits to 10, as RFC 9562 has them
fn uuid_v4(bits: u128) -> String {
    let bits = (bits & !(0xf << 76)) | (0x4 << 76);
    let bits = (bits & !(0x3 << 62)) | (0x2 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        bits >> 96,
        (bits >> 80) & 0xffff,
        (bits >> 64) & 0xffff,
        (bits >> 48) & 0xffff,
        bits & 0xffff_ffff_ffff
    )
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashSet;

    use proptest::prelude::*;

    use super::*;

    pub(in crate::server::request_id) fn is_uuid_v4(id: &str) -> bool {
        let groups: Vec<_> = id.split('-').map(str::len).collect();
        groups == [8, 4, 4, 4, 12]
            && id
                .chars()
                .all(|character| matches!(character, '0'..='9' | 'a'..='f' | '-'))
            && id.as_bytes()[14] == b'4'
            && matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
    }

    #[test]
    fn makes_a_different_version_4_uuid_each_time() {
        let generator = Generator::new();

        let made: Vec<_> = (0..1000).map(|_| generator.next()).collect();

        assert!(made.iter().all(|id| is_uuid_v4(id)), "{made:?}");
        assert_eq!(made.iter().collect::<HashSet<_>>().len(), made.len());
    }

    proptest! {
        #[test]
        fn lays_out_any_bits_as_a_version_4_uuid(bits in any::<u128>()) {
            prop_assert!(is_uuid_v4(&uuid_v4(bits)));
        }
    }
}
