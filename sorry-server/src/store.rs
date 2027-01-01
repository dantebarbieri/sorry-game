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
//! matching the server's historical behavior.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use game_accounts::protocol::{
    HISTORY_SCHEMA, HistoryEnd, HistoryReport, HistorySeatKind, OpenMatch, OutcomeKind, SeatEnd,
    SeatOutcome, SeatResult, Terminal,
};
use game_accounts::store::{Acknowledged, LedgerEntry};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::blocking::{blocking, wait_lock};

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
    /// Accounts identity bound to the seat (human account or bot account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guest: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameConfig {
    pub seed: u64,
    pub rules: String,
    pub num_players: usize,
    pub creator: usize,
    pub turn_timer_secs: Option<u64>,
    pub strategy_names: Vec<String>,
    /// Whether this game reports to the accounts ledger, and how.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<LedgerMode>,
    /// Unix seconds when the game started (ledger games only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Seats that forfeited, with the unix time of the forfeit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forfeits: Vec<(usize, i64)>,
    /// Seats whose `Finished` outcome has been staged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finished_reported: Vec<usize>,
    /// Actions taken by a human (not a bot or the turn timer). Games with
    /// none are not reported to the accounts history.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub human_actions: u64,
    /// Board side per seat when it isn't the rules' default (browser games
    /// may skip colors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_sides: Option<Vec<u8>>,
    /// Party link that opened the room, so it still works after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party_id: Option<uuid::Uuid>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LedgerMode {
    Rated,
    Casual,
}

/// An accounts-ledger write staged in the same transaction as a game write
/// (design §8.4), so the ledger never disagrees with the action log.
#[derive(Debug, Clone)]
pub enum LedgerStage {
    Open(Box<OpenMatch>),
    Outcome(SeatOutcome),
    Terminal(Terminal),
    /// Accounts history report (`accounts_history_outbox`).
    History(Box<HistoryReport>),
}

#[derive(Debug)]
struct LedgerError(&'static str);

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "accounts ledger: {}", self.0)
    }
}

impl std::error::Error for LedgerError {}

fn ledger_error(msg: &'static str) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(LedgerError(msg)))
}

fn json_error(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
}

fn load_ledger(tx: &Transaction<'_>, local_ref: &str) -> rusqlite::Result<Option<LedgerEntry>> {
    tx.query_row(
        "SELECT body FROM accounts_ledger WHERE local_ref = ?1",
        params![local_ref],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|body| serde_json::from_str(&body).map_err(json_error))
    .transpose()
}

fn save_ledger(tx: &Transaction<'_>, local_ref: &str, entry: &LedgerEntry) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE accounts_ledger SET body = ?1, deliverable = ?2 WHERE local_ref = ?3",
        params![
            serde_json::to_string(entry).map_err(json_error)?,
            i64::from(entry.next_item().is_some()),
            local_ref
        ],
    )?;
    Ok(())
}

/// Mirrors `game_accounts::store::StoreTx` staging rules so entries written
/// here are indistinguishable from ones the crate writes.
fn stage_ledger(
    tx: &Transaction<'_>,
    local_ref: &str,
    stage: &LedgerStage,
) -> rusqlite::Result<()> {
    match stage {
        LedgerStage::Open(open) => {
            let seats: std::collections::HashSet<_> = open.seats.iter().map(|s| s.seat).collect();
            let humans: Vec<_> = open
                .seats
                .iter()
                .filter(|s| !s.bot)
                .map(|s| s.account_id)
                .collect();
            let distinct: std::collections::HashSet<_> = humans.iter().collect();
            if open.seats.is_empty() || open.pool.is_empty() || open.rules_version.is_empty() {
                return Err(ledger_error("empty open fields"));
            }
            if seats.len() != open.seats.len() || distinct.len() != humans.len() {
                return Err(ledger_error("duplicate seat or account"));
            }
            if let Some(existing) = load_ledger(tx, local_ref)? {
                return if existing.open.item == **open {
                    Ok(())
                } else {
                    Err(ledger_error("conflicting open"))
                };
            }
            let entry = LedgerEntry {
                open: Acknowledged {
                    item: (**open).clone(),
                    acked: false,
                },
                outcomes: vec![],
                terminal: None,
                queued_waiting: false,
                opened: None,
            };
            tx.execute(
                "INSERT INTO accounts_ledger (local_ref, body) VALUES (?1, ?2)",
                params![
                    local_ref,
                    serde_json::to_string(&entry).map_err(json_error)?
                ],
            )?;
            Ok(())
        }
        LedgerStage::Outcome(outcome) => {
            let mut entry =
                load_ledger(tx, local_ref)?.ok_or_else(|| ledger_error("missing match"))?;
            if let Some(existing) = entry.outcomes.iter().find(|o| o.item.seat == outcome.seat) {
                return if existing.item == *outcome {
                    Ok(())
                } else {
                    Err(ledger_error("conflicting seat outcome"))
                };
            }
            if entry.terminal.is_some() {
                return Err(ledger_error("outcome after terminal"));
            }
            if !entry.open.item.seats.iter().any(|s| s.seat == outcome.seat)
                || (outcome.kind == OutcomeKind::Finished) != outcome.place.is_some()
                || outcome
                    .place
                    .is_some_and(|p| p == 0 || p as usize > entry.open.item.seats.len())
            {
                return Err(ledger_error("invalid seat outcome"));
            }
            entry.outcomes.push(Acknowledged {
                item: outcome.clone(),
                acked: false,
            });
            save_ledger(tx, local_ref, &entry)
        }
        LedgerStage::Terminal(terminal) => {
            // The entry may already be gone once a terminal was acknowledged.
            let Some(mut entry) = load_ledger(tx, local_ref)? else {
                return Ok(());
            };
            if let Some(existing) = &entry.terminal {
                return if existing.item == *terminal {
                    Ok(())
                } else {
                    Err(ledger_error("conflicting terminal"))
                };
            }
            entry.terminal = Some(Acknowledged {
                item: terminal.clone(),
                acked: false,
            });
            save_ledger(tx, local_ref, &entry)
        }
        LedgerStage::History(report) => {
            // History is best effort: a bad or conflicting report is logged
            // and dropped, never blocking the game write it rides along with.
            if let Err(e) = stage_history(tx, local_ref, report) {
                tracing::error!(%local_ref, "could not stage history report: {e}");
            }
            Ok(())
        }
    }
}

/// Mirrors `game_accounts::store::StoreTx::report_history`.
fn stage_history(
    tx: &Transaction<'_>,
    local_ref: &str,
    report: &HistoryReport,
) -> rusqlite::Result<()> {
    let seats: std::collections::HashSet<_> = report.seats.iter().map(|s| s.seat).collect();
    if report.schema != HISTORY_SCHEMA
        || report.seats.is_empty()
        || report.seats.len() > 8
        || seats.len() != report.seats.len()
        || report.rules_version.is_empty()
    {
        return Err(ledger_error("invalid history report"));
    }
    let abandoned = report.end == HistoryEnd::Abandoned;
    if report.seats.iter().any(|s| {
        (s.kind == HistorySeatKind::Bot) != s.bot.is_some()
            || (abandoned && (s.result != SeatResult::None || s.end == SeatEnd::Completed))
            || (!abandoned && s.end == SeatEnd::Abandoned)
    }) {
        return Err(ledger_error("invalid history seat"));
    }
    let body = serde_json::to_string(report).map_err(json_error)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT body FROM accounts_history_outbox WHERE local_ref = ?1",
            params![local_ref],
            |r| r.get(0),
        )
        .optional()?;
    match existing {
        Some(stored) if stored == body => Ok(()),
        Some(_) => Err(ledger_error("conflicting history report")),
        None => {
            tx.execute(
                "INSERT INTO accounts_history_outbox (local_ref, body) VALUES (?1, ?2)",
                params![local_ref, body],
            )?;
            Ok(())
        }
    }
}

fn write_replay(
    tx: &Transaction<'_>,
    local_ref: &str,
    f: &FinishRecord<'_>,
    now: i64,
) -> rusqlite::Result<()> {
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
    Ok(())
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

/// Longest a quiesce may last; the deploy script can't freeze games longer.
pub const MAX_QUIESCE_SECS: u64 = 120;
/// How long clients/bots wait before resending a `paused` action.
pub const PAUSED_RETRY_MS: u64 = 1000;

/// Error carried inside `rusqlite::Error` when a write is refused because
/// the store is quiesced. Detect with [`is_paused_error`].
#[derive(Debug)]
struct PausedError;

impl std::fmt::Display for PausedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("paused")
    }
}

impl std::error::Error for PausedError {}

fn paused_error() -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(PausedError))
}

pub fn is_paused_error(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::ToSqlConversionFailure(inner) if inner.is::<PausedError>())
}

/// Active quiesce (deploy barrier, design §8.5). In memory only, so a new
/// process always starts unpaused.
#[derive(Debug, Clone, Copy)]
pub struct Quiesce {
    pub generation: u64,
    pub since: Instant,
    pub until: Instant,
}

#[derive(Default)]
struct QuiesceSlot {
    current: Option<Quiesce>,
    next_generation: u64,
}

pub struct Store {
    conn: Mutex<Connection>,
    persistent: bool,
    quiesce: Mutex<QuiesceSlot>,
}

impl Store {
    pub fn open_dir(dir: &Path) -> rusqlite::Result<Self> {
        std::fs::create_dir_all(dir)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let conn = Connection::open(dir.join("game.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Self::init(conn, true)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?, false)
    }

    /// Open `dir/game.db` read-only, without creating or migrating anything
    /// (`game-admin check-compat` / `export-replays` against the live
    /// store). Falls back to `immutable=1` when the volume itself is
    /// read-only and the WAL index can't be opened.
    pub fn open_read_only(dir: &Path) -> rusqlite::Result<Self> {
        use rusqlite::OpenFlags;
        let path = dir.join("game.db");
        if !path.exists() {
            return Err(rusqlite::Error::InvalidPath(path));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let uri = |extra: &str| {
            format!(
                "file:{}?mode=ro{extra}",
                path.to_string_lossy()
                    .replace('\\', "/")
                    .replace('?', "%3f")
                    .replace('#', "%23")
            )
        };
        let probe = |conn: &Connection| {
            conn.query_row("SELECT count(*) FROM game_rooms", [], |r| {
                r.get::<_, i64>(0)
            })
        };
        let conn = match Connection::open_with_flags(uri(""), flags) {
            Ok(c) if probe(&c).is_ok() => c,
            _ => {
                let c = Connection::open_with_flags(uri("&immutable=1"), flags)?;
                probe(&c)?;
                c
            }
        };
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Self {
            conn: Mutex::new(conn),
            persistent: true,
            quiesce: Mutex::new(QuiesceSlot::default()),
        })
    }

    /// `STATE_DIR` if set (and non-empty), else in-memory.
    pub fn from_env() -> rusqlite::Result<Self> {
        match std::env::var("STATE_DIR") {
            Ok(dir) if !dir.trim().is_empty() => Self::open_dir(Path::new(&dir)),
            _ => Self::open_in_memory(),
        }
    }

    fn init(conn: Connection, persistent: bool) -> rusqlite::Result<Self> {
        // Shares game.db with the accounts client's own (sqlx) connections.
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS accounts_ledger (
                local_ref    TEXT PRIMARY KEY,
                body         TEXT NOT NULL,
                attempts     BIGINT NOT NULL DEFAULT 0,
                next_attempt BIGINT NOT NULL DEFAULT 0,
                parked       BIGINT NOT NULL DEFAULT 0,
                deliverable  BIGINT NOT NULL DEFAULT 1
            );
            CREATE TABLE IF NOT EXISTS accounts_history_outbox (
                local_ref    TEXT PRIMARY KEY,
                body         TEXT NOT NULL,
                attempts     BIGINT NOT NULL DEFAULT 0,
                next_attempt BIGINT NOT NULL DEFAULT 0,
                parked       BIGINT NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS game_rooms (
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
            );
            CREATE TABLE IF NOT EXISTS local_submissions (
                local_ref   TEXT PRIMARY KEY,
                account_id  TEXT NOT NULL,
                body_sha256 TEXT NOT NULL,
                received_at INTEGER NOT NULL
            );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            persistent,
            quiesce: Mutex::new(QuiesceSlot::default()),
        })
    }

    fn quiesce_slot(&self) -> std::sync::MutexGuard<'_, QuiesceSlot> {
        self.quiesce.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Pause all writes for up to `ttl` (capped at [`MAX_QUIESCE_SECS`]).
    /// Takes the write lock first, so it returns only after any in-flight
    /// commit has finished; every later commit is refused until release.
    /// Re-quiescing while paused extends the TTL and keeps `since`.
    pub fn quiesce(&self, ttl: Duration) -> Quiesce {
        let ttl = ttl.min(Duration::from_secs(MAX_QUIESCE_SECS));
        let _write = self.conn();
        let mut slot = self.quiesce_slot();
        let now = Instant::now();
        let since = match slot.current {
            Some(q) if q.until > now => q.since,
            _ => now,
        };
        slot.next_generation += 1;
        let q = Quiesce {
            generation: slot.next_generation,
            since,
            until: now + ttl,
        };
        slot.current = Some(q);
        q
    }

    /// Lift the quiesce. With `generation`, only if it is still the current
    /// one (so a stale TTL timer can't end a newer quiesce). Returns the
    /// lifted quiesce, if any.
    pub fn release(&self, generation: Option<u64>) -> Option<Quiesce> {
        let mut slot = self.quiesce_slot();
        match (slot.current, generation) {
            (Some(q), Some(g)) if q.generation != g => None,
            (current, _) => {
                slot.current = None;
                current
            }
        }
    }

    /// The active quiesce, or `None` (also once its TTL has passed, even if
    /// the release task hasn't run yet).
    pub fn quiesced(&self) -> Option<Quiesce> {
        let slot = self.quiesce_slot();
        slot.current.filter(|q| q.until > Instant::now())
    }

    pub fn is_paused(&self) -> bool {
        self.quiesced().is_some()
    }

    /// The quiesce not yet released, even if its TTL has passed. Timers use
    /// it to freeze over `[since, min(now, until)]` until the release task
    /// credits the pause, so an expiry never makes a clock jump.
    pub fn unreleased_quiesce(&self) -> Option<Quiesce> {
        self.quiesce_slot().current
    }

    /// Whether games survive a restart (i.e. `STATE_DIR` was set).
    pub fn is_persistent(&self) -> bool {
        self.persistent
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        wait_lock(|| self.conn.try_lock(), || self.conn.lock())
    }

    pub fn create_game(
        &self,
        rec: &GameRoomRecord,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let seats = serde_json::to_string(&rec.seats).expect("seats serialize");
        let config = serde_json::to_string(&rec.config).expect("config serializes");
        let mut conn = self.conn();
        if self.is_paused() {
            return Err(paused_error());
        }
        let tx = begin(&mut conn)?;
        tx.execute(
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
        for stage in ledger {
            stage_ledger(&tx, &rec.local_ref, stage)?;
        }
        tx.commit()
    }

    /// Commit one action (and, for the final action, the replay bundle and
    /// `finished` status, plus any accounts-ledger items) in a single
    /// transaction.
    pub fn append_action(
        &self,
        local_ref: &str,
        action: &ActionRecord,
        config: &GameConfig,
        finish: Option<FinishRecord<'_>>,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        if self.is_paused() {
            return Err(paused_error());
        }
        let tx = begin(&mut conn)?;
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
            write_replay(&tx, local_ref, &f, now)?;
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
        for stage in ledger {
            stage_ledger(&tx, local_ref, stage)?;
        }
        tx.commit()
    }

    pub fn set_status(&self, local_ref: &str, status: &str) -> rusqlite::Result<()> {
        self.set_status_with(local_ref, status, &[])
    }

    /// End a game without a result: status, an optional replay bundle (if
    /// none is stored yet) and ledger/history items in one transaction.
    pub fn end_game_with(
        &self,
        local_ref: &str,
        status: &str,
        replay: Option<FinishRecord<'_>>,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = begin(&mut conn)?;
        let now = now_secs();
        tx.execute(
            "UPDATE game_rooms SET status = ?2, updated_at = ?3 WHERE local_ref = ?1",
            params![local_ref, status, now],
        )?;
        if let Some(f) = replay {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM game_replays WHERE local_ref = ?1)",
                params![local_ref],
                |r| r.get(0),
            )?;
            if !exists {
                write_replay(&tx, local_ref, &f, now)?;
            }
        }
        for stage in ledger {
            stage_ledger(&tx, local_ref, stage)?;
        }
        tx.commit()
    }

    /// The staged (undelivered) history report for a game, if any.
    pub fn history_report(&self, local_ref: &str) -> rusqlite::Result<Option<HistoryReport>> {
        self.conn()
            .query_row(
                "SELECT body FROM accounts_history_outbox WHERE local_ref = ?1",
                params![local_ref],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|b| serde_json::from_str(&b).map_err(json_error))
            .transpose()
    }

    /// Body hash of a stored browser-game submission, if any.
    pub fn local_submission(&self, local_ref: &str) -> rusqlite::Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT body_sha256 FROM local_submissions WHERE local_ref = ?1",
                params![local_ref],
                |r| r.get(0),
            )
            .optional()
    }

    /// Store a verified browser-played game as a finished game (room,
    /// actions, replay bundle) and stage its history report, all in one
    /// transaction. Returns the hash already stored if `rec.local_ref` was
    /// submitted before (nothing is written then).
    pub fn store_local_game(
        &self,
        rec: &GameRoomRecord,
        account_id: uuid::Uuid,
        body_sha256: &str,
        actions: &[ActionRecord],
        finish: FinishRecord<'_>,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<Option<String>> {
        let seats = serde_json::to_string(&rec.seats).map_err(json_error)?;
        let config = serde_json::to_string(&rec.config).map_err(json_error)?;
        let mut conn = self.conn();
        if self.is_paused() {
            return Err(paused_error());
        }
        let tx = begin(&mut conn)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT body_sha256 FROM local_submissions WHERE local_ref = ?1",
                params![rec.local_ref],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_some() {
            return Ok(existing);
        }
        let now = now_secs();
        tx.execute(
            "INSERT INTO local_submissions (local_ref, account_id, body_sha256, received_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![rec.local_ref, account_id.to_string(), body_sha256, now],
        )?;
        tx.execute(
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
                STATUS_FINISHED,
                now
            ],
        )?;
        if self.persistent {
            for a in actions {
                tx.execute(
                    "INSERT INTO game_actions (local_ref, idx, actor_seat, action, state_hash, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        rec.local_ref,
                        a.idx as i64,
                        a.actor_seat as i64,
                        a.action_json,
                        a.state_hash,
                        now
                    ],
                )?;
            }
        }
        write_replay(&tx, &rec.local_ref, &finish, now)?;
        if !self.persistent {
            tx.execute(
                "DELETE FROM game_replays WHERE local_ref NOT IN (
                    SELECT local_ref FROM game_replays ORDER BY finished_at DESC, rowid DESC LIMIT ?1
                )",
                params![MEMORY_REPLAY_CAP],
            )?;
        }
        for stage in ledger {
            stage_ledger(&tx, &rec.local_ref, stage)?;
        }
        tx.commit()?;
        Ok(None)
    }

    /// Seats of a game as recorded at start (and on forfeit).
    pub fn game_seats(
        &self,
        local_ref: &str,
    ) -> rusqlite::Result<Option<(Vec<SeatRecord>, GameConfig)>> {
        let row: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT seats, config FROM game_rooms WHERE local_ref = ?1",
                params![local_ref],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(s, c)| {
            Ok((
                serde_json::from_str(&s).map_err(json_error)?,
                serde_json::from_str(&c).map_err(json_error)?,
            ))
        })
        .transpose()
    }

    /// Update a game's status together with ledger items (e.g. an
    /// `Abandon` terminal when a rated game is reaped).
    pub fn set_status_with(
        &self,
        local_ref: &str,
        status: &str,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = begin(&mut conn)?;
        tx.execute(
            "UPDATE game_rooms SET status = ?2, updated_at = ?3 WHERE local_ref = ?1",
            params![local_ref, status, now_secs()],
        )?;
        for stage in ledger {
            stage_ledger(&tx, local_ref, stage)?;
        }
        tx.commit()
    }

    /// Stage ledger items and a config update without logging an action
    /// (forfeit takeover).
    pub fn stage(
        &self,
        local_ref: &str,
        config: &GameConfig,
        seats: &[SeatRecord],
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        if self.is_paused() {
            return Err(paused_error());
        }
        let tx = begin(&mut conn)?;
        tx.execute(
            "UPDATE game_rooms SET config = ?2, seats = ?3, updated_at = ?4 WHERE local_ref = ?1",
            params![
                local_ref,
                serde_json::to_string(config).map_err(json_error)?,
                serde_json::to_string(seats).map_err(json_error)?,
                now_secs()
            ],
        )?;
        for stage in ledger {
            stage_ledger(&tx, local_ref, stage)?;
        }
        tx.commit()
    }

    /// Stage ledger items for a match that has no game record (a queued
    /// open that never started).
    pub fn stage_ledger_only(
        &self,
        local_ref: &str,
        ledger: &[LedgerStage],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        if self.is_paused() {
            return Err(paused_error());
        }
        let tx = begin(&mut conn)?;
        for stage in ledger {
            stage_ledger(&tx, local_ref, stage)?;
        }
        tx.commit()
    }

    /// The accounts-ledger entry for a game, if any is still pending.
    pub fn ledger_entry(&self, local_ref: &str) -> rusqlite::Result<Option<LedgerEntry>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let entry = load_ledger(&tx, local_ref)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Rooms whose game was in progress when the process last stopped.
    /// Rows that fail to parse are returned as `Err` so the caller can mark
    /// them unrecoverable.
    pub fn active_games(&self) -> rusqlite::Result<Vec<Result<GameRoomRecord, (String, String)>>> {
        self.game_records(
            "SELECT local_ref, room_code, seats, config, rules_rev, engine_build
             FROM game_rooms WHERE status = ?1 ORDER BY updated_at",
            STATUS_ACTIVE,
        )
    }

    /// Finished rooms that have no stored replay bundle (`export-replays`
    /// rebuilds one from the action log).
    pub fn finished_without_replay(
        &self,
    ) -> rusqlite::Result<Vec<Result<GameRoomRecord, (String, String)>>> {
        self.game_records(
            "SELECT local_ref, room_code, seats, config, rules_rev, engine_build
             FROM game_rooms r WHERE status = ?1
               AND NOT EXISTS (SELECT 1 FROM game_replays p WHERE p.local_ref = r.local_ref)
             ORDER BY updated_at",
            STATUS_FINISHED,
        )
    }

    /// Call `f(local_ref, bundle)` for every stored replay bundle.
    pub fn for_each_replay(
        &self,
        mut f: impl FnMut(&str, &[u8]) -> std::io::Result<()>,
    ) -> rusqlite::Result<usize> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT local_ref, bundle FROM game_replays ORDER BY finished_at, rowid")?;
        let mut rows = stmt.query([])?;
        let mut n = 0;
        while let Some(row) = rows.next()? {
            let local_ref: String = row.get(0)?;
            let bundle: Vec<u8> = row.get(1)?;
            f(&local_ref, &bundle)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            n += 1;
        }
        Ok(n)
    }

    fn game_records(
        &self,
        sql: &str,
        status: &str,
    ) -> rusqlite::Result<Vec<Result<GameRoomRecord, (String, String)>>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![status], |r| {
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

/// Starts a write. This is where it waits for any other writer of the file, such
/// as the accounts client; from here on the file is ours, and reads never wait.
fn begin(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    blocking(|| conn.transaction_with_behavior(TransactionBehavior::Immediate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Design test 11(b): a commit already in flight finishes first, and
    /// `quiesce` returns only after it; the next commit is refused.
    #[test]
    fn quiesce_waits_for_in_flight_commit() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let writer = {
            let store = store.clone();
            std::thread::spawn(move || {
                let conn = store.conn();
                locked_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                conn.execute(
                    "INSERT INTO game_rooms
                        (local_ref, room_code, seats, config, rules_rev, engine_build, status, updated_at)
                     VALUES ('r1', 'CODE', '[]', '{}', 2, 'test', 'active', 0)",
                    [],
                )
                .unwrap();
                Instant::now()
            })
        };
        locked_rx.recv().unwrap();
        let q = store.quiesce(Duration::from_secs(5));
        let committed_at = writer.join().unwrap();
        assert!(
            q.since >= committed_at,
            "quiesce returned before the commit"
        );
        assert_eq!(store.status("r1").unwrap().as_deref(), Some(STATUS_ACTIVE));
        assert!(store.is_paused());
    }

    #[test]
    fn quiesce_ttl_is_capped_and_generation_guards_release() {
        let store = Store::open_in_memory().unwrap();
        let q1 = store.quiesce(Duration::from_secs(10_000));
        assert!(q1.until - q1.since <= Duration::from_secs(MAX_QUIESCE_SECS));
        let q2 = store.quiesce(Duration::from_secs(5));
        assert_eq!(q2.since, q1.since, "re-quiesce keeps the original start");
        assert!(
            store.release(Some(q1.generation)).is_none(),
            "stale TTL timer"
        );
        assert!(store.is_paused());
        assert!(store.release(Some(q2.generation)).is_some());
        assert!(!store.is_paused());
    }
}
