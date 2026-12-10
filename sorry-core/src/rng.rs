//! Deterministic per-decision strategy RNG.
//!
//! Bots must never draw from the gameplay RNG: if they did, replaying a
//! recorded action log (which never calls a strategy) would leave the
//! gameplay RNG in a different state than the live game, and the next deck
//! reshuffle would diverge. Instead each decision gets a fresh `StdRng`
//! seeded from `hash(game_seed, "strategy", decision_idx, seat)`.

use rand::SeedableRng;
use rand::rngs::StdRng;

/// ASCII "strategy" as a big-endian u64 — domain separator so the strategy
/// stream can never collide with the gameplay stream seeded by `seed`.
const STRATEGY_TAG: u64 = u64::from_be_bytes(*b"strategy");

fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Stable 64-bit seed for decision `decision_idx` made by `seat` in the
/// game seeded with `game_seed`. Identical on native and WASM.
pub fn strategy_seed(game_seed: u64, decision_idx: u64, seat: u8) -> u64 {
    let mut h = splitmix64(game_seed ^ STRATEGY_TAG);
    h = splitmix64(h ^ decision_idx);
    splitmix64(h ^ u64::from(seat))
}

/// Fresh RNG for one bot decision. See module docs.
pub fn strategy_rng(game_seed: u64, decision_idx: u64, seat: u8) -> StdRng {
    StdRng::seed_from_u64(strategy_seed(game_seed, decision_idx, seat))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_depends_on_every_input() {
        let base = strategy_seed(1, 2, 3);
        assert_eq!(base, strategy_seed(1, 2, 3));
        assert_ne!(base, strategy_seed(0, 2, 3));
        assert_ne!(base, strategy_seed(1, 3, 3));
        assert_ne!(base, strategy_seed(1, 2, 2));
    }

    #[test]
    fn seed_is_pinned() {
        // Changing this value changes every bot decision ever recorded with
        // `RngMode::Split`; bump `RULES_REV` if you must.
        const PINNED: u64 = 3_770_564_212_472_419_515;
        assert_eq!(strategy_seed(42, 7, 1), PINNED);
    }
}
