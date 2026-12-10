//! Durable game ledger (accounts design §8.5).
//!
//! Every applied action is committed to SQLite *before* it is broadcast, so
//! a restart (nightly image update, crash) can rebuild each in-progress
//! game by replaying its log with `InteractiveGame::replay` and resume it.
//! Finished games get a replay bundle written in the same transaction as
//! their final action.
//!
//! With `STATE_DIR` set the database lives at `STATE_DIR/game.db` (WAL,
//! `synchronous=FULL`). Without it an in-memory database is used: replays
//! still work for the life of the process but nothing survives a restart,
//! matching the server's historical behaviour.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Finished replays kept by an in-memory store before the oldest are pruned.
const MEMORY_REPLAY_CAP: i64 = 200;

pub const STATUS_ACTIVE: &str = "active";
pub const STATUS_FINISHED: &str = "finished";
pub const STATUS_UNRECOVERABLE: &str = "unrecoverable";
/// Room was reaped (everyone gone) before the game ended. Not resumed.
pub const STATUS_ABANDONED: &str = "abandoned";

/// Build identifier recorded alongside every game. Override at compile time
/// with `SORRY_ENGINE_BUILD` (e.g. a git SHA) for sharper diagnostics.
pub fn engine_build() -> String {
    option_env!("SORRY_ENGINE_BUILD")
        .unwrap_or(concat!("sorry-server/", env!("CARGO_PKG_VERSION")))
        .to_string()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Persisted seat — enough to rebuild a `PlayerSlot` after restart,
/// including the session token so clients reconnect transparently.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SeatRecord {
    pub name: String,
    /// `"Human"`, or the bot's strategy name.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_strategy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameConfig {
    pub seed: u64,
    pub rules: String,
    pub num_players: usize,
    pub creator: usize,
    pub turn_timer_secs: Option<u64>,
    pub strategy_names: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GameRoomRecord {
    pub local_ref: String,
    pub room_code: String,
    pub seats: Vec<SeatRecord>,
    pub config: GameConfig,
    pub rules_rev: u32,
    pub engine_build: String,
}

#[derive(Debug, Clone)]
pub struct ActionRecord {
    pub idx: u64,
    pub actor_seat: usize,
    pub action_json: String,
    pub state_hash: String,
}

/// Final-action extras written atomically with the last action.
pub struct FinishRecord<'a> {
    pub replay_format: u32,
    pub rules_rev: u32,
    pub bundle_json: &'a [u8],
}

pub struct Store {
    conn: Mutex<Connection>,
    persistent: bool,
}

impl Store {
    pub fn open_dir(dir: &Path) -> rusqlite::Result<Self> {
        std::fs::create_dir_all(dir).map_err(|e| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(e))
        })?;
        let conn = Connection::open(dir.join("game.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Self::init(conn, true)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?, false)
    }

    /// `STATE_DIR` if set (and non-empty), else in-memory.
    pub fn from_env() -> rusqlite::Result<Self> {
        match std::env::var("STATE_DIR") {
            Ok(dir) if !dir.trim().is_empty() => Self::open_dir(Path::new(&dir)),
            _ => Self::open_in_memory(),
        }
    }

    fn init(conn: Connection, persistent: bool) -> rusqlite::Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS game_rooms (
                local_ref    TEXT PRIMARY KEY,
                room_code    TEXT NOT NULL,
                seats        TEXT NOT NULL,
                config       TEXT NOT NULL,
                rules_rev    INTEGER NOT NULL,
                engine_build TEXT NOT NULL,
                status       TEXT NOT NULL,
                updated_at   INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS game_rooms_status ON game_rooms(status);
            CREATE TABLE IF NOT EXISTS game_actions (
                local_ref  TEXT NOT NULL,
                idx        INTEGER NOT NULL,
                actor_seat INTEGER NOT NULL,
                action     TEXT NOT NULL,
                state_hash TEXT NOT NULL,
                at         INTEGER NOT NULL,
                PRIMARY KEY (local_ref, idx)
            );
            CREATE TABLE IF NOT EXISTS game_replays (
                local_ref     TEXT PRIMARY KEY,
                replay_format INTEGER NOT NULL,
                rules_rev     INTEGER NOT NULL,
                engine_build  TEXT NOT NULL,
                bundle        BLOB NOT NULL,
                finished_at   INTEGER NOT NULL
            );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            persistent,
        })
    }

    /// Whether games survive a restart (i.e. `STATE_DIR` was set).
    pub fn is_persistent(&self) -> bool {
        self.persistent
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn create_game(&self, rec: &GameRoomRecord) -> rusqlite::Result<()> {
        let seats = serde_json::to_string(&rec.seats).expect("seats serialize");
        let config = serde_json::to_string(&rec.config).expect("config serializes");
        self.conn().execute(
            "INSERT INTO game_rooms
                (local_ref, room_code, seats, config, rules_rev, engine_build, status, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                rec.local_ref,
                rec.room_code,
                seats,
                config,
                rec.rules_rev,
                rec.engine_build,
                STATUS_ACTIVE,
                now_secs()
            ],
        )?;
        Ok(())
    }

    /// Commit one action (and, for the final action, the replay bundle and
    /// `finished` status) in a single transaction.
    pub fn append_action(
        &self,
        local_ref: &str,
        action: &ActionRecord,
        config: &GameConfig,
        finish: Option<FinishRecord<'_>>,
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = now_secs();
        tx.execute(
            "INSERT INTO game_actions (local_ref, idx, actor_seat, action, state_hash, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                local_ref,
                action.idx as i64,
                action.actor_seat as i64,
                action.action_json,
                action.state_hash,
                now
            ],
        )?;
        let config_json = serde_json::to_string(config).expect("config serializes");
        let status = if finish.is_some() {
            STATUS_FINISHED
        } else {
            STATUS_ACTIVE
        };
        tx.execute(
            "UPDATE game_rooms SET config = ?2, status = ?3, updated_at = ?4 WHERE local_ref = ?1",
            params![local_ref, config_json, status, now],
        )?;
        if let Some(f) = finish {
            tx.execute(
                "INSERT OR REPLACE INTO game_replays
                    (local_ref, replay_format, rules_rev, engine_build, bundle, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    local_ref,
                    f.replay_format,
                    f.rules_rev,
                    engine_build(),
                    f.bundle_json,
                    now
                ],
            )?;
            if !self.persistent {
                tx.execute(
                    "DELETE FROM game_actions WHERE local_ref = ?1",
                    params![local_ref],
                )?;
                tx.execute(
                    "DELETE FROM game_replays WHERE local_ref NOT IN (
                        SELECT local_ref FROM game_replays ORDER BY finished_at DESC, rowid DESC LIMIT ?1
                    )",
                    params![MEMORY_REPLAY_CAP],
                )?;
            }
        }
        tx.commit()
    }

    pub fn set_status(&self, local_ref: &str, status: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "UPDATE game_rooms SET status = ?2, updated_at = ?3 WHERE local_ref = ?1",
            params![local_ref, status, now_secs()],
        )?;
        Ok(())
    }

    /// Rooms whose game was in progress when the process last stopped.
    /// Rows that fail to parse are returned as `Err` so the caller can mark
    /// them unrecoverable.
    pub fn active_games(&self) -> rusqlite::Result<Vec<Result<GameRoomRecord, (String, String)>>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT local_ref, room_code, seats, config, rules_rev, engine_build
             FROM game_rooms WHERE status = ?1 ORDER BY updated_at",
        )?;
        let rows = stmt.query_map(params![STATUS_ACTIVE], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (local_ref, room_code, seats, config, rules_rev, engine_build) = row?;
            let parsed = serde_json::from_str::<Vec<SeatRecord>>(&seats)
                .map_err(|e| format!("seats: {e}"))
                .and_then(|seats| {
                    serde_json::from_str::<GameConfig>(&config)
                        .map(|config| (seats, config))
                        .map_err(|e| format!("config: {e}"))
                });
            out.push(match parsed {
                Ok((seats, config)) => Ok(GameRoomRecord {
                    local_ref,
                    room_code,
                    seats,
                    config,
                    rules_rev,
                    engine_build,
                }),
                Err(e) => Err((local_ref, e)),
            });
        }
        Ok(out)
    }

    pub fn actions(&self, local_ref: &str) -> rusqlite::Result<Vec<ActionRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT idx, actor_seat, action, state_hash FROM game_actions
             WHERE local_ref = ?1 ORDER BY idx",
        )?;
        let rows = stmt.query_map(params![local_ref], |r| {
            Ok(ActionRecord {
                idx: r.get::<_, i64>(0)? as u64,
                actor_seat: r.get::<_, i64>(1)? as usize,
                action_json: r.get(2)?,
                state_hash: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    /// Replay bundle JSON for a finished game; `None` while it is live or
    /// unknown.
    pub fn replay_bundle(&self, local_ref: &str) -> rusqlite::Result<Option<Vec<u8>>> {
        self.conn()
            .query_row(
                "SELECT bundle FROM game_replays WHERE local_ref = ?1",
                params![local_ref],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn status(&self, local_ref: &str) -> rusqlite::Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT status FROM game_rooms WHERE local_ref = ?1",
                params![local_ref],
                |r| r.get(0),
            )
            .optional()
    }
}
