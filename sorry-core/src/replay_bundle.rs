//! Replay bundles (accounts design §8.6) — a self-contained JSON record of a
//! finished game that any client can step through without running a
//! strategy or the engine.
//!
//! `steps[i].view_after` is the public (observer) view after action `i`, so
//! a viewer can render any step directly. `history` is the full
//! `GameHistory`, which the existing frontend replay (`board/replay.ts`)
//! already understands.

use serde::{Deserialize, Serialize};

use crate::board::PlayerId;
use crate::card::Card;
use crate::error::Result;
use crate::history::GameHistory;
use crate::interactive::{ActionNeeded, InteractiveGame, PlayerAction, PlayerView};
use crate::moves::Move;
use crate::rules::Rules;

pub const REPLAY_FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaySeat {
    pub seat: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub display_name: String,
    /// Board colour of the seat ("Red", "Blue", "Yellow", "Green").
    pub symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_strategy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayOutcome {
    /// Seats in finishing order (1st first). For Play Out this is the full
    /// placement order; for Standard it is just the winner.
    pub placements: Vec<usize>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayHeader {
    pub seats: Vec<ReplaySeat>,
    pub config: serde_json::Value,
    pub outcome: ReplayOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayStep {
    pub idx: usize,
    pub actor_seat: usize,
    pub action: PlayerAction,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
    pub view_after: PlayerView,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayBundle {
    pub replay_format: u32,
    pub game: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    pub rules_rev: u32,
    pub engine_build: String,
    pub seed: u64,
    pub header: ReplayHeader,
    pub steps: Vec<ReplayStep>,
    /// Full engine history — consumed by the existing frontend replay.
    pub history: GameHistory,
}

pub const SIDE_NAMES: [&str; 4] = ["Red", "Blue", "Yellow", "Green"];

/// Inputs for [`build_replay_bundle`] that the engine can't know.
pub struct ReplayMeta {
    pub variant: Option<String>,
    pub engine_build: String,
    pub config: serde_json::Value,
    /// Per seat: (display_name, account_id, bot_strategy).
    pub seats: Vec<(String, Option<String>, Option<String>)>,
}

/// Rebuild the game from `seed` + `actions` (never calling a strategy) and
/// emit a bundle with a public view after every step.
pub fn build_replay_bundle(
    rules: Box<dyn Rules>,
    strategy_names: Vec<String>,
    seed: u64,
    actions: &[PlayerAction],
    meta: ReplayMeta,
) -> Result<ReplayBundle> {
    let num_players = strategy_names.len();
    let mut game = InteractiveGame::new_with_strategy_names(rules, strategy_names, seed)?;
    let mut steps = Vec::with_capacity(actions.len());
    for (idx, action) in actions.iter().enumerate() {
        let (actor, card) = match game.action_needed() {
            ActionNeeded::ChooseCard { player, .. } => (*player, None),
            ActionNeeded::ChooseMove { player, card, .. } => (*player, Some(*card)),
            ActionNeeded::GameOver { .. } => (game.current_player(), None),
        };
        game.apply_action(action.clone())?;
        steps.push(ReplayStep {
            idx,
            actor_seat: actor.0 as usize,
            action: action.clone(),
            label: label_for(actor, card, action),
            annotation: None,
            view_after: game.get_observer_view(),
        });
    }

    let history = game.history().clone();
    let sides = game.get_full_state().seat_sides;
    let seats = (0..num_players)
        .map(|seat| {
            let (display_name, account_id, bot_strategy) =
                meta.seats.get(seat).cloned().unwrap_or_default();
            let side = sides.get(seat).copied().unwrap_or(seat as u8) as usize;
            ReplaySeat {
                seat,
                account_id,
                display_name,
                symbol: SIDE_NAMES.get(side).copied().unwrap_or("?").to_string(),
                bot_strategy,
            }
        })
        .collect();

    Ok(ReplayBundle {
        replay_format: REPLAY_FORMAT,
        game: "sorry".to_string(),
        variant: meta.variant,
        rules_rev: history.rules_rev,
        engine_build: meta.engine_build,
        seed,
        header: ReplayHeader {
            seats,
            config: meta.config,
            outcome: ReplayOutcome {
                placements: history.winners.iter().map(|p| p.0 as usize).collect(),
                truncated: history.truncated,
            },
        },
        steps,
        history,
    })
}

fn card_label(card: Card) -> String {
    match card.rank() {
        Some(r) => r.to_string(),
        None => "Sorry!".to_string(),
    }
}

fn label_for(actor: PlayerId, card: Option<Card>, action: &PlayerAction) -> String {
    let who = format!("Seat {}", actor.0 + 1);
    match action {
        PlayerAction::ChooseCard { hand_index } => {
            format!("{who} chooses card #{}", hand_index + 1)
        }
        PlayerAction::PlayMove { mv } => {
            let card = card.map(card_label).unwrap_or_else(|| "?".to_string());
            let what = match mv {
                Move::Pass => "passes".to_string(),
                Move::Advance { .. } => "moves forward".to_string(),
                Move::Retreat { .. } => "moves backward".to_string(),
                Move::SplitSeven { .. } => "splits the 7".to_string(),
                Move::SwapEleven { .. } => "swaps places".to_string(),
                Move::StartPawn { .. } => "starts a pawn".to_string(),
                Move::Sorry { .. } => "plays Sorry!".to_string(),
            };
            format!("{who} plays {card}: {what}")
        }
    }
}
