use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::board::{BoardState, PlayerId, SpaceId};
use crate::card::Card;
use crate::moves::{Move, legal_moves};
use crate::rules::Rules;

/// Public information available to a strategy when it is asked to make a
/// decision. Sorry! has no hidden state (all pawn positions are public), so
/// the view is a straightforward snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyView {
    pub my_player: PlayerId,
    pub num_players: usize,
    /// Persistent hand. Empty when `Rules::hand_size() == 0`.
    pub hand: Vec<Card>,
    /// The card just drawn for this turn. Only set when `hand_size() == 0`.
    pub drawn_card: Option<Card>,
    /// `pawn_positions[player][pawn]` → SpaceId. All public in Sorry!.
    pub pawn_positions: Vec<Vec<SpaceId>>,
    /// Full discard pile contents, oldest first.
    pub discard: Vec<Card>,
    pub deck_remaining: usize,
    pub current_player_turn: PlayerId,
    /// The most recent player to have a pawn bumped back to their Start
    /// area — by any means (normal landing bump, slide traversal, or a
    /// Sorry card). Set once per game start to `None` and overwritten as
    /// bumps happen. Used by strategies like `Sidekick` that target a
    /// recently-weakened opponent.
    #[serde(default)]
    pub last_bump_victim: Option<PlayerId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyDescription {
    pub name: String,
    pub summary: String,
    pub complexity: Complexity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Complexity {
    Trivial,
    Low,
    Medium,
    High,
}

/// How much a card is worth holding on to; the lowest is discarded first.
fn keep_value(card: Card) -> u8 {
    match card {
        Card::Twelve => 0,
        Card::Eight => 1,
        Card::Five => 2,
        Card::Three => 3,
        Card::Ten => 4,
        Card::Four => 5,
        Card::Seven => 6,
        Card::Eleven => 7,
        Card::Two => 8,
        Card::One => 9,
        Card::Sorry => 10,
    }
}

pub trait Strategy: Send + Sync {
    fn name(&self) -> &str;

    fn describe(&self) -> StrategyDescription {
        StrategyDescription {
            name: self.name().to_string(),
            summary: String::new(),
            complexity: Complexity::Trivial,
        }
    }

    /// Only invoked when `Rules::hand_size() > 0`. Returns an index into
    /// `view.hand`.
    ///
    /// The default asks `choose_move` for the best move across the whole
    /// hand and plays the card it belongs to, so each strategy's own
    /// priorities pick the card. When passing looks best, it throws away
    /// the least useful card that can't move.
    fn choose_card(&self, view: &StrategyView, rules: &dyn Rules, rng: &mut dyn RngCore) -> usize {
        let board = BoardState::from_positions(view.pawn_positions.clone());
        let options: Vec<Vec<Move>> = view
            .hand
            .iter()
            .map(|c| legal_moves(rules, &board, view.my_player, *c))
            .collect();
        let mut all: Vec<Move> = Vec::new();
        for mv in options.iter().flatten() {
            if !all.contains(mv) {
                all.push(mv.clone());
            }
        }
        // `card` only matters to strategies that treat some cards as an
        // order to act (Reverse retreats on a 4 or 10). A plain card lets
        // them weigh the whole hand instead.
        let mv = self.choose_move(view, rules, Card::Three, &all, rng);
        (0..view.hand.len())
            .filter(|i| options[*i].contains(&mv))
            .min_by_key(|i| match mv {
                Move::Pass => keep_value(view.hand[*i]),
                _ => 0,
            })
            .unwrap_or(0)
    }

    /// Pick a move from the provided legal set. Implementations MUST return
    /// one of the moves in `legal` (the engine rejects foreign moves).
    fn choose_move(
        &self,
        view: &StrategyView,
        rules: &dyn Rules,
        card: Card,
        legal: &[Move],
        rng: &mut dyn RngCore,
    ) -> Move;
}
