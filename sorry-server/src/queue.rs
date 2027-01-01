//! Matchmaking rooms (design §10.2). Accounts pairs players and sends
//! `CreateRoom`; the game reserves the seats and acknowledges with a room
//! code. Once every reserved player has connected, the match is opened with
//! `open_queued_match` before the join deadline — only then does the game
//! start. A deadline miss, a 409 or a `CancelRoom` closes the room instead.

use std::sync::Arc;
use std::time::{Duration, Instant};

use game_accounts::client::unix_now;
use game_accounts::protocol::{
    AccountsEvent, MatchSource, RequestId, RoomRequestState, RoomStart, Seat, TimeControl,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::AppState;
use crate::accounts::{self, Accounts, CASUAL_POOL, LEDGER_RULES, LEDGER_SEATS, RATED_POOL};
use crate::lobby::{Lobby, SessionRef, UPDATING};
use crate::messages::{PlayerSlotType, ServerMessage};
use crate::room::{BroadcastTarget, PAUSED, Room, RoomPhase, SharedRoom, SlotAccount};
use crate::session::SessionToken;
use crate::store::{LedgerMode, PAUSED_RETRY_MS};

/// Join window when `CreateRoom` carries no deadline.
const DEFAULT_JOIN_WINDOW: Duration = Duration::from_secs(120);
/// Shown to players when the match can't be opened.
pub const NOT_STARTED: &str = "Match couldn't start — re-queue?";
/// Refusal for a rated request with a bot seat (matches the accounts-side
/// reason).
pub const BOT_PRESENT: &str = "bot_present";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueStatus {
    /// Seats reserved; waiting for every player to connect.
    Waiting,
    /// Everyone is here; confirming the open with accounts.
    Starting,
    /// Opened and in play; the room stays locked until game over.
    Playing,
}

impl QueueStatus {
    pub fn label(self) -> &'static str {
        match self {
            QueueStatus::Waiting => "waiting",
            QueueStatus::Starting => "starting",
            QueueStatus::Playing => "playing",
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueueInfo {
    pub request_id: RequestId,
    pub mode: LedgerMode,
    pub local_ref: Uuid,
    pub seed: u64,
    pub seats: Vec<Seat>,
    pub join_deadline: Instant,
    pub status: QueueStatus,
}

/// A matchmaking open accounts has acknowledged; see
/// [`Room::start_game_with`].
#[derive(Debug, Clone)]
pub struct QueuedStart {
    pub mode: LedgerMode,
    pub seed: u64,
    pub local_ref: Uuid,
}

pub struct CreateRoom {
    pub request_id: RequestId,
    pub seats: Vec<Seat>,
    pub pool: String,
    pub rules_version: String,
    pub rated: bool,
    pub time_control: TimeControl,
    pub start: RoomStart,
    pub join_deadline: Option<i64>,
}

impl Lobby {
    /// Reserve a room for a matchmaking request. Idempotent per
    /// `request_id`: a redelivered request gets the same room code.
    pub fn create_queue_room(&self, req: CreateRoom) -> Result<String, String> {
        if let Some(code) = self.queue_requests.get(&req.request_id) {
            return Ok(code.clone());
        }
        let accounts = self.accounts.as_ref().ok_or("accounts disabled")?;
        let mode = match (req.pool.as_str(), req.rated) {
            (RATED_POOL, true) => LedgerMode::Rated,
            (CASUAL_POOL, false) => LedgerMode::Casual,
            _ => {
                return Err(format!(
                    "unsupported pool {} (rated={})",
                    req.pool, req.rated
                ));
            }
        };
        if req.rules_version != sorry_core::RULES_REV.to_string() {
            return Err(format!(
                "rules_version {} != {}",
                req.rules_version,
                sorry_core::RULES_REV
            ));
        }
        if req.start != RoomStart::OnJoin {
            return Err("only on_join start is supported".to_string());
        }
        // Humans vs bots never counts for rating: bots are rated only as a
        // yardstick. Rated games are four humans; any bot seat is casual.
        if mode == LedgerMode::Rated && req.seats.iter().any(|s| s.bot) {
            return Err(BOT_PRESENT.to_string());
        }
        let TimeControl::Realtime { turn_secs } = req.time_control else {
            return Err("only realtime time control is supported".to_string());
        };
        if turn_secs == 0 {
            return Err("turn_secs must be positive".to_string());
        }
        let mut seats = req.seats.clone();
        seats.sort_by_key(|s| s.seat);
        if seats.len() != LEDGER_SEATS
            || seats.iter().enumerate().any(|(i, s)| s.seat as usize != i)
        {
            return Err("need seats 0-3".to_string());
        }
        let humans: Vec<Uuid> = seats
            .iter()
            .filter(|s| !s.bot)
            .map(|s| s.account_id)
            .collect();
        let distinct: std::collections::HashSet<_> = humans.iter().collect();
        if humans.is_empty() || distinct.len() != humans.len() {
            return Err("need distinct human accounts".to_string());
        }
        let now = unix_now();
        let join_deadline = match req.join_deadline {
            Some(at) if at <= now => return Err("join deadline passed".to_string()),
            Some(at) => Instant::now() + Duration::from_secs((at - now) as u64),
            None => Instant::now() + DEFAULT_JOIN_WINDOW,
        };
        let mut slots = Vec::with_capacity(seats.len());
        for s in &seats {
            if s.bot {
                let strategy = accounts
                    .bot_strategy(s.account_id)
                    .ok_or_else(|| format!("unknown bot account {}", s.account_id))?;
                sorry_core::strategies::validate_table(&strategy, seats.len(), "PlayOut")
                    .map_err(|e| e.to_string())?;
                slots.push(PlayerSlotType::Bot { strategy });
            } else {
                slots.push(PlayerSlotType::Human);
            }
        }
        if self.rooms.len() >= self.max_rooms {
            return Err("Server is at maximum room capacity".to_string());
        }
        if self.refusing_new_rooms() {
            return Err(UPDATING.to_string());
        }

        let code = self.generate_code();
        let mut room = Room::new(
            code.clone(),
            String::new(),
            LEDGER_SEATS,
            Some(LEDGER_RULES.to_string()),
        );
        room.store = Some(self.store.clone());
        room.accounts = Some(accounts.clone());
        room.turn_timer_secs = Some(u64::from(turn_secs));
        let mut tokens = Vec::new();
        for (i, (seat, slot_type)) in seats.iter().zip(slots).enumerate() {
            let p = &mut room.players[i];
            if slot_type == PlayerSlotType::Human {
                p.name = format!("Player {}", i + 1);
                let token = SessionToken::new();
                p.session_token = Some(token.clone());
                p.account = Some(SlotAccount {
                    id: seat.account_id,
                    guest: false,
                });
                tokens.push((token, i));
            }
            p.slot_type = slot_type;
        }
        room.name_bots();
        room.creator = tokens.first().map_or(0, |(_, i)| *i);
        room.queue = Some(QueueInfo {
            request_id: req.request_id,
            mode,
            local_ref: Uuid::new_v4(),
            seed: rand::random(),
            seats,
            join_deadline,
            status: QueueStatus::Waiting,
        });
        self.rooms.insert(code.clone(), Arc::new(Mutex::new(room)));
        for (token, slot) in tokens {
            self.sessions.insert(
                token.to_string(),
                SessionRef::Player {
                    code: code.clone(),
                    slot,
                },
            );
        }
        self.queue_requests.insert(req.request_id, code.clone());
        Ok(code)
    }

    /// Close a matchmaking room that hasn't started: drop it and its
    /// sessions, telling anyone connected why. Returns whether it closed.
    pub async fn close_queue_room(&self, code: &str, reason: &str) -> bool {
        let Some(room) = self.get_room(code) else {
            return false;
        };
        let g = room.lock().await;
        if g.phase != RoomPhase::Lobby || g.queue.is_none() {
            return false;
        }
        for (i, p) in g.players.iter().enumerate() {
            if p.connected {
                let _ = g.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::Kicked {
                        reason: reason.to_string(),
                    },
                ));
            }
            if let Some(t) = &p.session_token {
                self.sessions.remove(t.as_str());
            }
        }
        for s in &g.spectators {
            self.sessions.remove(s.session_token.as_str());
        }
        drop(g);
        self.rooms.remove(code);
        tracing::info!(room = %code, "closed matchmaking room: {reason}");
        true
    }
}

/// Handle a matchmaking event from the accounts stream.
pub async fn handle_event(state: &AppState, accounts: &Arc<Accounts>, event: AccountsEvent) {
    match event {
        AccountsEvent::CreateRoom {
            request_id,
            seats,
            pool,
            rules_version,
            variant,
            rated,
            time_control,
            start,
            join_deadline,
        } => {
            let result = if !variant.is_empty() && variant != LEDGER_RULES {
                Err(format!("unsupported variant {variant}"))
            } else {
                state.lobby.create_queue_room(CreateRoom {
                    request_id,
                    seats,
                    pool,
                    rules_version,
                    rated,
                    time_control,
                    start,
                    join_deadline,
                })
            };
            let ack = match &result {
                Ok(code) => {
                    tracing::info!(%request_id, room = %code, "matchmaking room reserved");
                    schedule_expiry(state.clone(), code.clone());
                    RoomRequestState::Created {
                        room_code: code.clone(),
                    }
                }
                Err(reason) => {
                    tracing::warn!(%request_id, "matchmaking room refused: {reason}");
                    RoomRequestState::Failed {
                        reason: reason.clone(),
                    }
                }
            };
            if let Err(e) = accounts.client.room_request_ack(request_id, ack).await {
                tracing::warn!(%request_id, "room request ack failed: {e}");
            }
        }
        AccountsEvent::CancelRoom { request_id } => {
            let code = state
                .lobby
                .queue_requests
                .get(&request_id)
                .map(|c| c.clone());
            if let Some(code) = code {
                state.lobby.close_queue_room(&code, "Match canceled").await;
            }
        }
        _ => {}
    }
}

/// Follow the accounts event stream for matchmaking requests.
pub fn spawn_events(state: AppState, accounts: Arc<Accounts>) -> tokio::task::JoinHandle<()> {
    let mut rx = accounts.client.events();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => handle_event(&state, &accounts, envelope.event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("matchmaking events lagged by {n}");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

/// Close the room if its players haven't all arrived by the deadline.
fn schedule_expiry(state: AppState, code: String) {
    tokio::spawn(async move {
        let deadline = {
            let Some(room) = state.lobby.get_room(&code) else {
                return;
            };
            let g = room.lock().await;
            match &g.queue {
                Some(q) => q.join_deadline,
                None => return,
            }
        };
        tokio::time::sleep_until(deadline.into()).await;
        let waiting = match state.lobby.get_room(&code) {
            Some(room) => room
                .lock()
                .await
                .queue
                .as_ref()
                .is_some_and(|q| q.status == QueueStatus::Waiting),
            None => false,
        };
        if waiting {
            state
                .lobby
                .close_queue_room(&code, "Not everyone joined in time")
                .await;
        }
    });
}

/// Start a matchmaking room once every reserved player is connected: open
/// the match with accounts first, then begin play.
pub async fn maybe_start(state: &AppState, room: &SharedRoom) {
    let (accounts, open, deadline, start) = {
        let mut g = room.lock().await;
        let Some(accounts) = g.accounts.clone() else {
            return;
        };
        let Some(q) = g.queue.as_ref() else {
            return;
        };
        if q.status != QueueStatus::Waiting
            || g.phase != RoomPhase::Lobby
            || g.players
                .iter()
                .any(|p| p.slot_type == PlayerSlotType::Human && !p.connected)
        {
            return;
        }
        let q = q.clone();
        let strategy_names: Vec<String> = g
            .players
            .iter()
            .map(|p| match &p.slot_type {
                PlayerSlotType::Bot { strategy } => strategy.clone(),
                _ => "Human".to_string(),
            })
            .collect();
        let seats: Vec<accounts::SeatAccount> = q
            .seats
            .iter()
            .map(|s| accounts::SeatAccount {
                account_id: s.account_id,
                bot: s.bot,
                guest: false,
            })
            .collect();
        let mut open = accounts::open_match(
            q.local_ref,
            q.mode,
            &g.code,
            &seats,
            g.turn_timer_secs,
            serde_json::json!({
                "seed": q.seed,
                "rules": g.rules_name,
                "strategy_names": strategy_names,
            }),
        );
        open.source = MatchSource::Queue;
        open.request_id = Some(q.request_id);
        if let Some(q) = g.queue.as_mut() {
            q.status = QueueStatus::Starting;
        }
        g.broadcast_lobby_state();
        let start = QueuedStart {
            mode: q.mode,
            seed: q.seed,
            local_ref: q.local_ref,
        };
        (accounts, open, q.join_deadline, start)
    };

    let state = state.clone();
    let room = room.clone();
    tokio::spawn(async move {
        let code = room.lock().await.code.clone();
        match accounts.client.open_queued_match(open, deadline).await {
            Ok(_) => loop {
                let mut g = room.lock().await;
                match g.start_game_with(Some(start.clone())) {
                    Ok(()) => {
                        if let Some(q) = g.queue.as_mut() {
                            q.status = QueueStatus::Playing;
                        }
                        g.broadcast_game_state();
                        drop(g);
                        crate::ws::drive_turn(room.clone()).await;
                        tracing::info!(room = %code, "matchmaking game started");
                        return;
                    }
                    Err(e) if e == PAUSED => {
                        drop(g);
                        tokio::time::sleep(Duration::from_millis(PAUSED_RETRY_MS)).await;
                    }
                    Err(e) => {
                        tracing::error!(room = %code, "queued game failed to start: {e}");
                        let store = g.store.clone();
                        drop(g);
                        if let Some(store) = store {
                            abandon_opened(&store, start.local_ref);
                        }
                        state.lobby.close_queue_room(&code, NOT_STARTED).await;
                        return;
                    }
                }
            },
            Err(e) => {
                tracing::warn!(room = %code, "matchmaking open failed: {e}");
                state.lobby.close_queue_room(&code, NOT_STARTED).await;
            }
        }
    });
}

/// Void a match that accounts opened but the game couldn't start.
fn abandon_opened(store: &crate::store::Store, local_ref: Uuid) {
    use game_accounts::protocol::{AbandonReason, Terminal};
    let stage = crate::store::LedgerStage::Terminal(Terminal::Abandon {
        reason: AbandonReason::NoContest,
    });
    if let Err(e) = store.stage_ledger_only(&local_ref.to_string(), &[stage]) {
        tracing::error!(%local_ref, "could not abandon opened match: {e}");
    }
}
