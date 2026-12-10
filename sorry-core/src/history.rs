use serde::{Deserialize, Serialize};

use crate::board::PlayerId;
use crate::card::Card;
use crate::moves::{BumpEvent, Move, SlideEvent};

/// Engine rules revision. Bump whenever a change would make an existing
/// action log replay to a different state (deck semantics, RNG plumbing,
/// legal-move generation). The server refuses to resume a game whose
/// stored `rules_rev` differs from this value.
///
/// * `1` — legacy: strategies drew from the shared gameplay RNG.
/// * `2` — strategy RNG split (see [`crate::strategy_rng`]).
pub const RULES_REV: u32 = 2;

/// How bot decisions sourced randomness when the history was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RngMode {
    /// Strategies consumed the gameplay RNG. Histories written before
    /// `RULES_REV = 2` deserialize as this.
    #[default]
    Legacy,
    /// Each decision used a fresh RNG derived from
    /// `(seed, "strategy", decision_idx, seat)`; the gameplay RNG is touched
    /// only by shuffles and the starting-player draw.
    Split,
}

fn legacy_rules_rev() -> u32 {
    1
}

/// Full deterministic record of a game. `initial_deck_order` + `seed` +
/// `turns` are sufficient to reconstruct every intermediate state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameHistory {
    #[serde(default = "legacy_rules_rev")]
    pub rules_rev: u32,
    #[serde(default)]
    pub rng_mode: RngMode,
    pub seed: u64,
    pub num_players: usize,
    pub strategy_names: Vec<String>,
    pub rules_name: String,
    pub initial_deck_order: Vec<Card>,
    pub starting_player: PlayerId,
    pub turns: Vec<TurnRecord>,
    pub winners: Vec<PlayerId>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnRecord {
    pub player: PlayerId,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Action {
    Draw {
        card: Card,
    },
    /// Skipped when `Rules::hand_size() == 0`.
    ChooseCard {
        hand_index: usize,
        card: Card,
    },
    Play {
        card: Card,
        mv: Move,
        bumps: Vec<BumpEvent>,
        slides: Vec<SlideEvent>,
    },
    /// Deck ran out and was reshuffled from the discard pile.
    Reshuffle,
    /// The card granted an extra turn (only 2 in standard rules).
    ExtraTurnGranted,
}
