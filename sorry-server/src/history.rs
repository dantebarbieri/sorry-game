//! Accounts game-history reports (`game-accounts` `HistoryReport`, schema 1).
//!
//! Built from the persisted seats/config (so a resumed or unrecoverable
//! game reports the same way as a live one) and, when available, the
//! engine state for pawn counts and finish order.
//!
//! Placement:
//! * Play Out: finishers in finish order, then seats still playing, then
//!   forfeiters (latest forfeit first) — the same order rated results use.
//! * Standard: the winner is 1st; everyone else is ranked by pawns Home
//!   (descending) with standard competition ranking, so ties share a place
//!   (e.g. 1, 2, 2, 4).
//!
//! `result` is `win` for a sole 1st place, `draw` for a shared 1st place,
//! `loss` otherwise. Games that end without a result (truncated, reaped,
//! unrecoverable) are `abandoned` with `result: none` for every seat.

use std::collections::BTreeMap;

use game_accounts::protocol::{
    HISTORY_SCHEMA, HistoryBot, HistoryEnd, HistoryReport, HistorySeat, HistorySeatKind, ReplayRef,
    ScoreOrder, SeatEnd, SeatResult,
};
use serde_json::{Map, json};
use sorry_core::InteractiveGame;
use sorry_core::history::Action;

use crate::accounts::{self};
use crate::store::{self, GameConfig, LedgerMode, SeatRecord};
use crate::strategies::make_rules;

/// Everything a report is built from.
pub struct HistoryInput<'a> {
    pub seats: &'a [SeatRecord],
    pub config: &'a GameConfig,
    /// Engine state at the end, when it could be rebuilt.
    pub game: Option<&'a InteractiveGame>,
    pub moves: u64,
    /// Ended without a result (reaped, unrecoverable, turn cap).
    pub abandoned: bool,
    pub replay: ReplayRef,
    pub ended_at: i64,
}

/// Whether seat `i` belongs to a human (including a forfeited human whose
/// seat a bot took over).
pub(crate) fn is_human(seat: &SeatRecord, config: &GameConfig, i: usize) -> bool {
    seat.kind == "Human" || config.forfeits.iter().any(|(s, _)| *s == i)
}

/// The report for a finished game, or `None` when it must not be reported:
/// no human action, or no seat held by a signed-in full account.
pub fn build_report(input: HistoryInput<'_>) -> Option<HistoryReport> {
    let HistoryInput {
        seats,
        config,
        game,
        moves,
        replay,
        ended_at,
        ..
    } = input;
    if config.human_actions == 0 || moves == 0 {
        return None;
    }
    let any_full = seats
        .iter()
        .enumerate()
        .any(|(i, s)| is_human(s, config, i) && s.account_id.is_some() && !s.guest);
    if !any_full {
        return None;
    }

    let truncated = game.is_some_and(|g| g.history().truncated);
    let abandoned = input.abandoned || truncated || game.is_none_or(|g| !g.is_over());
    let n = seats.len();
    let rules_name = sorry_core::RulesName::parse(&config.rules);
    let play_out = rules_name.is_some_and(|r| r.play_out);
    let hand_size = rules_name.map_or(0, |r| r.hand_size);
    let finish_order: Vec<usize> = game
        .map(|g| g.history().winners.iter().map(|p| p.0 as usize).collect())
        .unwrap_or_default();
    let progress = game.map(|g| g.pawn_progress());
    let sides = config.seat_sides.clone().unwrap_or_else(|| {
        make_rules(&config.rules)
            .map(|r| r.seat_sides(n))
            .unwrap_or_else(|_| (0..n as u8).collect())
    });

    let places: Option<Vec<u16>> = (!abandoned).then(|| {
        if play_out {
            let mut out = vec![0; n];
            for p in accounts::placements(n, &finish_order, &config.forfeits) {
                out[p.seat as usize] = p.place;
            }
            out
        } else {
            standard_places(
                n,
                &finish_order,
                &progress.clone().unwrap_or_else(|| vec![(0, 0); n]),
            )
        }
    });
    let firsts = places
        .as_ref()
        .map_or(0, |p| p.iter().filter(|&&p| p == 1).count());

    let mut stats = vec![(0u64, 0u64); n];
    if let Some(g) = game {
        for turn in &g.history().turns {
            let p = turn.player.0 as usize;
            if p >= n {
                continue;
            }
            stats[p].1 += 1;
            for a in &turn.actions {
                if let Action::Play { bumps, .. } = a {
                    stats[p].0 += bumps.iter().filter(|b| b.player != turn.player).count() as u64;
                }
            }
        }
    }

    let report_seats = seats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let human = is_human(s, config, i);
            let kind = match (human, s.account_id, s.guest) {
                (false, _, _) => HistorySeatKind::Bot,
                (true, Some(_), false) => HistorySeatKind::Full,
                (true, Some(_), true) => HistorySeatKind::Guest,
                (true, None, _) => HistorySeatKind::Anonymous,
            };
            let place = places.as_ref().map(|p| p[i]);
            let result = match place {
                None => SeatResult::None,
                Some(1) if firsts == 1 => SeatResult::Win,
                Some(1) => SeatResult::Draw,
                Some(_) => SeatResult::Loss,
            };
            let forfeited = config.forfeits.iter().any(|(f, _)| *f == i);
            let end = if abandoned {
                SeatEnd::Abandoned
            } else if forfeited {
                SeatEnd::Forfeit
            } else if !config.forfeits.is_empty() {
                SeatEnd::OpponentForfeit
            } else {
                SeatEnd::Completed
            };
            let mut scores = BTreeMap::new();
            let mut score = None;
            if let Some((home, safety)) = progress.as_ref().and_then(|p| p.get(i)) {
                score = Some(*home as f64);
                scores.insert("pawns_home".to_string(), *home as f64);
                scores.insert("pawns_in_safety".to_string(), *safety as f64);
                scores.insert("bumps".to_string(), stats[i].0 as f64);
                scores.insert("turns".to_string(), stats[i].1 as f64);
            }
            let side = sides
                .get(i)
                .and_then(|s| sorry_core::replay_bundle::SIDE_NAMES.get(*s as usize))
                .map(|s| s.to_string());
            HistorySeat {
                seat: i as u16,
                account_id: s.account_id,
                kind,
                display_name: (!s.name.is_empty()).then(|| s.name.clone()),
                bot: (kind == HistorySeatKind::Bot).then(|| HistoryBot {
                    strategy: s.bot_strategy.clone().unwrap_or_else(|| {
                        config.strategy_names.get(i).cloned().unwrap_or_default()
                    }),
                    version: None,
                    difficulty: None,
                }),
                result,
                place,
                end,
                score,
                scores,
                side,
                facets: Map::new(),
            }
        })
        .collect();

    let rules_facet = if play_out { "play_out" } else { "standard" };
    let mut facets = Map::new();
    facets.insert("rules".into(), json!(rules_facet));
    if hand_size > 0 {
        facets.insert("hand_size".into(), json!(hand_size));
    }
    facets.insert("num_players".into(), json!(n));
    if let Some(t) = config.turn_timer_secs {
        facets.insert("turn_timer_secs".into(), json!(t));
    }
    let started_at = config.started_at;
    let rated = config.ledger == Some(LedgerMode::Rated);
    Some(HistoryReport {
        schema: HISTORY_SCHEMA,
        started_at,
        ended_at,
        duration_secs: started_at.map_or(0, |s| ended_at.saturating_sub(s).max(0) as u64),
        moves,
        end: if abandoned {
            HistoryEnd::Abandoned
        } else {
            HistoryEnd::Completed
        },
        rated,
        pool: match config.ledger {
            Some(LedgerMode::Rated) => accounts::RATED_POOL.to_string(),
            Some(LedgerMode::Casual) => accounts::CASUAL_POOL.to_string(),
            None if hand_size > 0 => "sorry:casual-grudges".to_string(),
            None if play_out => accounts::CASUAL_POOL.to_string(),
            None => "sorry:casual-standard".to_string(),
        },
        variant: config.rules.clone(),
        rules_version: sorry_core::RULES_REV.to_string(),
        engine_build: store::engine_build(),
        score_order: Some(ScoreOrder::Desc),
        seats: report_seats,
        metadata: json!({
            "rules": config.rules,
            "num_players": n,
            "turn_timer_secs": config.turn_timer_secs,
            "truncated": truncated,
            "finish_order": finish_order,
        }),
        facets,
        replay,
    })
}

/// Standard rules: finishers first in order, then the rest by pawns Home
/// (descending), ties sharing a place.
fn standard_places(n: usize, finish_order: &[usize], progress: &[(usize, usize)]) -> Vec<u16> {
    let mut out = vec![0u16; n];
    for (i, s) in finish_order.iter().enumerate() {
        if *s < n {
            out[*s] = i as u16 + 1;
        }
    }
    let mut rest: Vec<usize> = (0..n).filter(|s| !finish_order.contains(s)).collect();
    let home = |s: usize| progress.get(s).map_or(0, |p| p.0);
    rest.sort_by_key(|s| std::cmp::Reverse(home(*s)));
    let base = finish_order.len();
    for (i, s) in rest.iter().enumerate() {
        let place = if i > 0 && home(rest[i - 1]) == home(*s) {
            out[rest[i - 1]]
        } else {
            (base + i + 1) as u16
        };
        out[*s] = place;
    }
    out
}

/// `ReplayRef` for a stored bundle (the JSON bytes written to `game_replays`).
pub fn replay_ref(bundle_json: &[u8], finished_at: i64) -> ReplayRef {
    ReplayRef::for_bundle(&game_accounts::store::ReplayBundle {
        replay_format: sorry_core::REPLAY_FORMAT,
        rules_rev: sorry_core::RULES_REV,
        engine_build: store::engine_build(),
        bundle: String::from_utf8_lossy(bundle_json).into_owned(),
        finished_at,
    })
}

/// Seat accounts that may view a replay: human seats with an account id.
pub fn replay_viewers(seats: &[SeatRecord], config: &GameConfig) -> Vec<uuid::Uuid> {
    seats
        .iter()
        .enumerate()
        .filter(|(i, s)| is_human(s, config, *i))
        .filter_map(|(_, s)| s.account_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_ties_share_a_place() {
        let p = standard_places(4, &[2], &[(1, 0), (3, 0), (4, 0), (1, 0)]);
        assert_eq!(p, vec![3, 2, 1, 3]);
    }
}
