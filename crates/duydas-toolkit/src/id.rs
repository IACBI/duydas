//! Widget identity: a hash of the path from the root, with keys where the view gives them.

use std::hash::{DefaultHasher, Hash, Hasher};

/// A widget's identity from frame to frame.
///
/// A child's id mixes its parent's id with its key, or with its index among its siblings when
/// it has no key. Ids therefore follow the tree: a keyed child keeps its id, and so its state,
/// focus and scroll position, when siblings are inserted or removed before it, and everything
/// below it keeps theirs too. An unkeyed child's id moves with its index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(u64);

/// Separates the two kinds of child ids, so a key equal to an index never collides with it.
const INDEX_TAG: u64 = 0x6A09_E667_F3BC_C908;
const KEY_TAG: u64 = 0xBB67_AE85_84CA_A73B;

impl Id {
    /// The root widget's id.
    pub(crate) const ROOT: Self = Self(0x243F_6A88_85A3_08D3);

    /// The id of the child at `index`, for a child without a key.
    pub(crate) fn child(self, index: usize) -> Self {
        Self(mix(mix(self.0, INDEX_TAG), index as u64))
    }

    /// The id of a child with this key.
    pub(crate) fn keyed(self, key: u64) -> Self {
        Self(mix(mix(self.0, KEY_TAG), key))
    }

    /// The id that is this number.
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// The id as a number, for the renderer's scroll layers.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// The 64-bit key of a value: the same on every run and every machine.
pub(crate) fn key_of(value: &impl Hash) -> u64 {
    // DefaultHasher::new() uses fixed keys, so keys are stable across runs.
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Mixes two words into one: each output bit depends on every input bit.
fn mix(a: u64, b: u64) -> u64 {
    finalize(a ^ finalize(b.wrapping_add(0x9E37_79B9_7F4A_7C15)))
}

/// SplitMix64's finalizer.
fn finalize(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn indices_keys_and_parents_give_distinct_ids() {
        let mut seen = HashSet::new();
        let parents = [
            Id::ROOT,
            Id::ROOT.child(0),
            Id::ROOT.child(1),
            Id::ROOT.keyed(0),
        ];
        for parent in parents {
            for i in 0..1000 {
                assert!(seen.insert(parent.child(i)));
                assert!(seen.insert(parent.keyed(i as u64)));
            }
        }
    }

    #[test]
    fn keys_are_stable() {
        assert_eq!(key_of(&"message-42"), key_of(&"message-42"));
        assert_ne!(key_of(&"message-42"), key_of(&"message-43"));
        assert_eq!(Id::ROOT.keyed(7), Id::ROOT.keyed(7));
    }
}
