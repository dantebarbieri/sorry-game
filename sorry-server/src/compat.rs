//! Deploy gates over the game store (accounts design §8.5, §13.1):
//! `game-admin check-compat` and `game-admin export-replays`.
//!
//! Both run in the *candidate* image against the live `game.db`, opened
//! read-only, so they judge the stored games with the engine that is about
//! to take over.

use std::path::Path;

use serde::Serialize;

use crate::resume::{replay_active_log, replay_log};
use crate::store::{self, GameRoomRecord, Store};
use crate::strategies::make_rules;

/// An `active` game the candidate engine cannot resume.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Incompatible {
    pub local_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub room_code: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CompatReport {
    pub rules_rev: u32,
    pub engine_build: String,
    pub active: usize,
    pub incompatible: Vec<Incompatible>,
}

impl CompatReport {
    pub fn is_compatible(&self) -> bool {
        self.incompatible.is_empty()
    }
}

/// Every `active` game is incompatible if its `rules_rev` differs from this
/// engine's `RULES_REV` or replaying its log doesn't reproduce every stored
/// `state_hash` — exactly the checks resume makes, so a game that passes
/// here resumes after the deploy.
pub fn check_compat(store: &Store) -> rusqlite::Result<CompatReport> {
    let records = store.active_games()?;
    let mut incompatible = Vec::new();
    let active = records.len();
    for rec in records {
        match rec {
            Ok(rec) => {
                if let Err(reason) = replay_active_log(store, &rec) {
                    incompatible.push(Incompatible {
                        local_ref: rec.local_ref,
                        room_code: rec.room_code,
                        reason,
                    });
                }
            }
            Err((local_ref, e)) => incompatible.push(Incompatible {
                local_ref,
                room_code: String::new(),
                reason: format!("corrupt row ({e})"),
            }),
        }
    }
    Ok(CompatReport {
        rules_rev: sorry_core::RULES_REV,
        engine_build: store::engine_build(),
        active,
        incompatible,
    })
}

#[derive(Debug, Default, Clone, Serialize, PartialEq, Eq)]
pub struct ExportReport {
    /// Bundles copied from the store.
    pub stored: usize,
    /// Bundles rebuilt now for finished games that had none.
    pub rebuilt: usize,
    /// Finished games whose bundle could not be rebuilt.
    pub failed: Vec<Incompatible>,
}

/// Write `<local_ref>.json` into `dir` for every stored replay bundle, plus
/// the bundle this engine would write now for each `finished` game missing
/// one. The frontend `replay-check` consumes the directory.
pub fn export_replays(store: &Store, dir: &Path) -> std::io::Result<ExportReport> {
    std::fs::create_dir_all(dir)?;
    let write = |local_ref: &str, bundle: &[u8]| -> std::io::Result<()> {
        if local_ref.is_empty() || local_ref.contains(['/', '\\', '.']) {
            return Err(std::io::Error::other(format!(
                "unsafe local_ref {local_ref:?}"
            )));
        }
        std::fs::write(dir.join(format!("{local_ref}.json")), bundle)
    };
    let mut report = ExportReport {
        stored: store
            .for_each_replay(write)
            .map_err(std::io::Error::other)?,
        ..Default::default()
    };
    for rec in store
        .finished_without_replay()
        .map_err(std::io::Error::other)?
    {
        match rec.map_err(|(r, e)| (r, String::new(), format!("corrupt row ({e})"))) {
            Ok(rec) => match rebuild_bundle(store, &rec) {
                Ok(bundle) => {
                    write(&rec.local_ref, &bundle)?;
                    report.rebuilt += 1;
                }
                Err(reason) => report.failed.push(Incompatible {
                    local_ref: rec.local_ref,
                    room_code: rec.room_code,
                    reason,
                }),
            },
            Err((local_ref, room_code, reason)) => report.failed.push(Incompatible {
                local_ref,
                room_code,
                reason,
            }),
        }
    }
    Ok(report)
}

/// The replay bundle a finished room would have recorded, rebuilt from its
/// stored config, seats and verified action log.
pub fn rebuild_bundle(store: &Store, rec: &GameRoomRecord) -> Result<Vec<u8>, String> {
    let (_, log) = replay_log(store, rec)?;
    let cfg = &rec.config;
    let meta = sorry_core::ReplayMeta {
        variant: None,
        engine_build: store::engine_build(),
        config: serde_json::json!({
            "rules": cfg.rules,
            "num_players": cfg.num_players,
            "turn_timer_secs": cfg.turn_timer_secs,
        }),
        seats: rec
            .seats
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
    let bundle = sorry_core::build_replay_bundle(
        make_rules(&cfg.rules)?,
        cfg.strategy_names.clone(),
        cfg.seed,
        &log,
        meta,
    )
    .map_err(|e| e.to_string())?;
    serde_json::to_vec(&bundle).map_err(|e| e.to_string())
}
