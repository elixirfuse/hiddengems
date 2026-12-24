//! Made-up names for voices that nobody named yet: "Blue Heron" is easier to tell apart, and
//! to talk about, than "Speaker 7".

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};

const COLORS: [&str; 16] = [
    "Amber", "Blue", "Copper", "Coral", "Golden", "Green", "Indigo", "Ivory", "Jade", "Lilac",
    "Olive", "Red", "Ruby", "Silver", "Teal", "Violet",
];
const BIRDS: [&str; 24] = [
    "Bunting", "Crane", "Curlew", "Dove", "Egret", "Falcon", "Finch", "Hawk", "Heron", "Ibis",
    "Jay", "Kestrel", "Kite", "Lark", "Martin", "Osprey", "Owl", "Plover", "Raven", "Robin",
    "Starling", "Swallow", "Swift", "Wren",
];

/// An id that says nothing about the person: 128 random bits. `RandomState` is seeded by the
/// system, and this is a name for a row, not a secret.
pub fn new_voice_id() -> String {
    let random = || RandomState::new().hash_one(std::time::Instant::now());
    format!("{:016x}{:016x}", random(), random())
}

/// A name that is not in `taken`. The id decides which, so tests can expect one.
pub(super) fn nickname(id: &str, taken: &HashSet<String>) -> String {
    // FNV-1a, the same on every system.
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    let count = COLORS.len() * BIRDS.len();
    let first = (hash % count as u64) as usize;
    let name = |n: usize| format!("{} {}", COLORS[n % COLORS.len()], BIRDS[n / COLORS.len()]);
    (0..count)
        .map(|n| name((first + n) % count))
        .find(|name| !taken.contains(name))
        .unwrap_or_else(|| {
            (2..)
                .map(|n| format!("{} {n}", name(first)))
                .find(|name| !taken.contains(name))
                .expect("numbers do not run out")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_voice_gets_a_name_of_its_own() {
        let mut taken = HashSet::new();
        for n in 0..1_000 {
            let name = nickname(&format!("voice-{n}"), &taken);
            assert!(taken.insert(name.clone()), "{name} twice");
        }
        assert_ne!(new_voice_id(), new_voice_id());
        assert_eq!(new_voice_id().len(), 32);
    }
}
