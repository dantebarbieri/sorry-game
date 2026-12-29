//! Browser-played games (`POST /api/history/local`).
//!
//! A local game against the computer runs entirely in the browser's WASM
//! engine, so the server never sees it. When it ends, a signed-in full
//! account submits the complete record; the server replays it with the same
//! engine, checking every action for legality and that the game finished,
//! then stores it like a finished server game and stages the history report
//! built by [`crate::history::build_report`].

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sorry_core::{ActionNeeded, InteractiveGame, PlayerAction, RulesName};
use uuid::Uuid;

use crate::accounts::Accounts;
use crate::history::{self, HistoryInput};
use crate::store::{self, ActionRecord, FinishRecord, GameConfig, GameRoomRecord, SeatRecord};
use crate::strategies::{make_rules_with_sides, make_strategy};

pub const SUBMISSION_SCHEMA: u32 = 1;
/// Request body cap.
pub const MAX_BODY_BYTES: usize = 1 << 20;
/// Submissions allowed per account per [`RATE_WINDOW_SECS`].
pub const RATE_LIMIT: usize = 120;
pub const RATE_WINDOW_SECS: i64 = 3600;
/// Oldest `started_at` accepted, relative to `ended_at`.
pub const MAX_GAME_SECS: i64 = 7 * 24 * 3600;
/// Namespace for `local_ref = UUIDv5(ns, "sorry:<account>:<client_game_id>")`.
pub const LOCAL_REF_NAMESPACE: Uuid = Uuid::from_u128(0x9d3b5c1e_2f4a_4b8e_9a61_6c0d7e2f4a10);
pub const GAME_ID: &str = "sorry";
/// `room_code` recorded for browser games.
pub const LOCAL_ROOM_CODE: &str = "LOCAL";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSubmission {
    pub schema: u32,
    pub client_game_id: Uuid,
    pub rules_rev: u32,
    pub engine_build: String,
    pub started_at: String,
    pub ended_at: String,
    pub human_seat: usize,
    pub record: LocalRecord,
}

/// Everything needed to replay a browser game.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalRecord {
    /// A rules name (see [`RulesName`]), for example `"PlayOut"`.
    pub rules: String,
    pub seed: u64,
    /// One entry per engine player, in engine order.
    pub seats: Vec<LocalSeat>,
    /// Every action applied, human and computer, in order.
    pub actions: Vec<PlayerAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSeat {
    /// Board side (0=Red, 1=Blue, 2=Yellow, 3=Green).
    pub side: u8,
    /// Computer strategy; `None` for the human seat.
    #[serde(default)]
    pub strategy: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    InvalidRecord(String),
    UnsupportedRules,
}

pub fn local_ref(account_id: Uuid, client_game_id: Uuid) -> Uuid {
    Uuid::new_v5(
        &LOCAL_REF_NAMESPACE,
        format!("{GAME_ID}:{account_id}:{client_game_id}").as_bytes(),
    )
}

pub fn body_sha256(body: &[u8]) -> String {
    Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn parse_time(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.timestamp())
}

/// `(started_at, ended_at)` from untrusted client clocks: `ended_at` is
/// capped at `received`; `started_at` is used only when earlier than it and
/// within [`MAX_GAME_SECS`], else it equals `ended_at`.
pub fn clamp_times(started_at: &str, ended_at: &str, received: i64) -> (i64, i64) {
    let ended = parse_time(ended_at).map_or(received, |t| t.min(received));
    let started = parse_time(started_at)
        .filter(|s| *s < ended && ended - s <= MAX_GAME_SECS)
        .unwrap_or(ended);
    (started, ended)
}

/// Per-account sliding-window limiter.
#[derive(Default)]
pub struct RateLimiter {
    hits: Mutex<HashMap<Uuid, VecDeque<i64>>>,
}

impl RateLimiter {
    /// Record a submission at `now`; `false` when over the limit.
    pub fn allow(&self, account: Uuid, now: i64) -> bool {
        let mut hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        hits.retain(|_, q| q.back().is_some_and(|t| now - t < RATE_WINDOW_SECS));
        let q = hits.entry(account).or_default();
        while q.front().is_some_and(|t| now - t >= RATE_WINDOW_SECS) {
            q.pop_front();
        }
        if q.len() >= RATE_LIMIT {
            return false;
        }
        q.push_back(now);
        true
    }
}

/// A verified game ready to store.
pub struct Verified {
    pub room: GameRoomRecord,
    pub actions: Vec<ActionRecord>,
    pub bundle_json: Vec<u8>,
    pub report: Option<game_accounts::protocol::HistoryReport>,
}

/// Replay and check a submission for `player`, building everything that is
/// stored for it. `received` is the server's receive time (unix seconds).
pub fn verify(
    sub: &LocalSubmission,
    player: &game_accounts::auth::Player,
    accounts: Option<&Accounts>,
    local_ref: Uuid,
    received: i64,
) -> Result<Verified, Rejection> {
    let invalid = |m: &str| Rejection::InvalidRecord(m.to_string());
    if sub.schema != SUBMISSION_SCHEMA {
        return Err(invalid("unknown schema"));
    }
    if sub.rules_rev != sorry_core::RULES_REV {
        return Err(Rejection::UnsupportedRules);
    }
    let rec = &sub.record;
    if RulesName::parse(&rec.rules).is_none() {
        return Err(Rejection::UnsupportedRules);
    }
    let n = rec.seats.len();
    let humans: Vec<usize> = (0..n)
        .filter(|i| rec.seats[*i].strategy.is_none())
        .collect();
    if humans != [sub.human_seat] {
        return Err(invalid("exactly one human seat is required"));
    }
    for s in &rec.seats {
        if let Some(name) = &s.strategy {
            make_strategy(name).map_err(|e| invalid(&e))?;
        }
    }
    let sides: Vec<u8> = rec.seats.iter().map(|s| s.side).collect();
    let rules = || make_rules_with_sides(&rec.rules, sides.clone()).map_err(|e| invalid(&e));
    let strategy_names: Vec<String> = rec
        .seats
        .iter()
        .map(|s| s.strategy.clone().unwrap_or_else(|| "Human".to_string()))
        .collect();

    let mut game =
        InteractiveGame::new_with_strategy_names(rules()?, strategy_names.clone(), rec.seed)
            .map_err(|e| invalid(&e.to_string()))?;
    let mut actions = Vec::with_capacity(rec.actions.len());
    let mut human_actions = 0;
    for (idx, action) in rec.actions.iter().enumerate() {
        let actor = match game.action_needed() {
            ActionNeeded::ChooseCard { player, .. } | ActionNeeded::ChooseMove { player, .. } => {
                player.0 as usize
            }
            ActionNeeded::GameOver { .. } => return Err(invalid("action after the game ended")),
        };
        game.apply_action(action.clone())
            .map_err(|e| invalid(&format!("action {idx}: {e}")))?;
        if actor == sub.human_seat {
            human_actions += 1;
        }
        actions.push(ActionRecord {
            idx: idx as u64,
            actor_seat: actor,
            action_json: serde_json::to_string(action).map_err(|e| invalid(&e.to_string()))?,
            state_hash: game.state_hash(),
        });
    }
    match game.action_needed() {
        ActionNeeded::GameOver {
            truncated: false, ..
        } => {}
        _ => return Err(invalid("the game did not finish")),
    }

    let (started_at, ended_at) = clamp_times(&sub.started_at, &sub.ended_at, received);
    let seats: Vec<SeatRecord> = rec
        .seats
        .iter()
        .enumerate()
        .map(|(i, s)| match &s.strategy {
            None => SeatRecord {
                name: player.name.clone(),
                kind: "Human".to_string(),
                bot_strategy: None,
                session_token: None,
                account_id: Some(player.id),
                guest: false,
            },
            Some(strategy) => SeatRecord {
                name: format!(
                    "{} ({strategy})",
                    sorry_core::replay_bundle::SIDE_NAMES
                        .get(sides[i] as usize)
                        .copied()
                        .unwrap_or("Bot")
                ),
                kind: "Bot".to_string(),
                bot_strategy: Some(strategy.clone()),
                session_token: None,
                account_id: accounts.and_then(|a| a.bot_account(strategy)),
                guest: false,
            },
        })
        .collect();
    let config = GameConfig {
        seed: rec.seed,
        rules: rec.rules.clone(),
        num_players: n,
        creator: sub.human_seat,
        turn_timer_secs: None,
        strategy_names: strategy_names.clone(),
        ledger: None,
        started_at: Some(started_at),
        forfeits: vec![],
        finished_reported: vec![],
        human_actions,
        seat_sides: Some(sides.clone()),
        party_id: None,
    };

    let meta = sorry_core::ReplayMeta {
        variant: None,
        engine_build: store::engine_build(),
        config: serde_json::json!({
            "rules": rec.rules,
            "num_players": n,
            "turn_timer_secs": null,
            "mode": "local",
        }),
        seats: seats
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.account_id.map(|a| a.to_string()),
                    s.bot_strategy.clone(),
                )
            })
            .collect(),
    };
    let bundle =
        sorry_core::build_replay_bundle(rules()?, strategy_names, rec.seed, &rec.actions, meta)
            .map_err(|e| invalid(&e.to_string()))?;
    let bundle_json = serde_json::to_vec(&bundle).map_err(|e| invalid(&e.to_string()))?;

    let report = accounts.and_then(|_| {
        let mut report = history::build_report(HistoryInput {
            seats: &seats,
            config: &config,
            game: Some(&game),
            moves: actions.len() as u64,
            abandoned: false,
            replay: history::replay_ref(&bundle_json, ended_at),
            ended_at,
        })?;
        report
            .facets
            .insert("mode".into(), serde_json::json!("local"));
        if let Some(m) = report.metadata.as_object_mut() {
            m.insert("mode".into(), serde_json::json!("local"));
            m.insert(
                "client_engine_build".into(),
                serde_json::json!(sub.engine_build),
            );
        }
        Some(report)
    });

    Ok(Verified {
        room: GameRoomRecord {
            local_ref: local_ref.to_string(),
            room_code: LOCAL_ROOM_CODE.to_string(),
            seats,
            config,
            rules_rev: sorry_core::RULES_REV,
            engine_build: store::engine_build(),
        },
        actions,
        bundle_json,
        report,
    })
}

/// What a stored submission's response says.
pub enum StoreOutcome {
    Stored,
    Duplicate,
    Conflict,
}

/// Store a verified game (or detect a resubmission).
pub fn store(
    store: &store::Store,
    v: &Verified,
    account: Uuid,
    sha: &str,
) -> rusqlite::Result<StoreOutcome> {
    let stages: Vec<_> = v
        .report
        .clone()
        .map(|r| store::LedgerStage::History(Box::new(r)))
        .into_iter()
        .collect();
    let existing = store.store_local_game(
        &v.room,
        account,
        sha,
        &v.actions,
        FinishRecord {
            replay_format: sorry_core::REPLAY_FORMAT,
            rules_rev: sorry_core::RULES_REV,
            bundle_json: &v.bundle_json,
        },
        &stages,
    )?;
    Ok(match existing {
        None => StoreOutcome::Stored,
        Some(h) if h == sha => StoreOutcome::Duplicate,
        Some(_) => StoreOutcome::Conflict,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ref_is_uuid_v5_of_game_account_and_client_id() {
        let a = Uuid::nil();
        let c = Uuid::from_u128(1);
        let r = local_ref(a, c);
        assert_eq!(r.get_version_num(), 5);
        assert_eq!(
            r,
            Uuid::new_v5(
                &"9d3b5c1e-2f4a-4b8e-9a61-6c0d7e2f4a10".parse().unwrap(),
                format!("sorry:{a}:{c}").as_bytes()
            )
        );
        assert_ne!(r, local_ref(c, a));
    }

    #[test]
    fn timestamps_are_clamped() {
        let now = 1_800_000_000;
        let t = |s: i64| chrono::DateTime::from_timestamp(s, 0).unwrap().to_rfc3339();
        assert_eq!(
            clamp_times(&t(now - 60), &t(now - 10), now),
            (now - 60, now - 10)
        );
        // Future end is capped at receive time.
        assert_eq!(
            clamp_times(&t(now - 60), &t(now + 999), now),
            (now - 60, now)
        );
        // Start after end, too old, or garbage falls back to the end.
        assert_eq!(clamp_times(&t(now + 5), &t(now), now), (now, now));
        assert_eq!(
            clamp_times(&t(now - MAX_GAME_SECS - 1), &t(now), now),
            (now, now)
        );
        assert_eq!(clamp_times("nope", "nope", now), (now, now));
    }

    #[test]
    fn rate_limit_window() {
        let r = RateLimiter::default();
        let a = Uuid::from_u128(7);
        for _ in 0..RATE_LIMIT {
            assert!(r.allow(a, 100));
        }
        assert!(!r.allow(a, 100));
        assert!(r.allow(Uuid::from_u128(8), 100), "per account");
        assert!(r.allow(a, 100 + RATE_WINDOW_SECS), "window slides");
    }
}
