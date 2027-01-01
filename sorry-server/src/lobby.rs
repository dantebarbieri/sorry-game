use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use rand::Rng;
use tokio::sync::Mutex;
use uuid::Uuid;

use game_accounts::auth::Player;
use game_accounts::protocol::{AbandonReason, Terminal};

use crate::accounts::Accounts;
use crate::messages::{PlayerSlotType, ServerMessage};
use crate::room::{BroadcastTarget, Room, RoomPhase, SharedRoom, SlotAccount};
use crate::session::SessionToken;
use crate::store::{self, LedgerStage, Store};

const ROOM_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const ROOM_CODE_LEN: usize = 6;
const LOBBY_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// `create_room` error while the server is quiesced for a deploy; the HTTP
/// layer maps it to 503.
pub const UPDATING: &str = "updating";

/// Seats and rules of a room opened from a party link; the same defaults as
/// the online lobby. The host can fill seats nobody takes with bots.
const PARTY_NUM_PLAYERS: usize = 4;
const PARTY_RULES: &str = "Standard";

/// A seat obtained through a party link.
#[derive(Debug)]
pub struct PartySeat {
    pub code: String,
    pub token: SessionToken,
    pub player_index: usize,
    pub created: bool,
}

/// Who a session token authenticates as inside a room.
#[derive(Debug, Clone)]
pub enum SessionRef {
    Player { code: String, slot: usize },
    Spectator { code: String },
}

impl SessionRef {
    pub fn code(&self) -> &str {
        match self {
            SessionRef::Player { code, .. } => code,
            SessionRef::Spectator { code } => code,
        }
    }
}

pub struct Lobby {
    pub rooms: DashMap<String, SharedRoom>,
    pub sessions: DashMap<String, SessionRef>,
    pub max_rooms: usize,
    pub store: Arc<Store>,
    /// Accounts integration; `None` (the default) keeps anonymous play.
    pub accounts: Option<Arc<Accounts>>,
    /// Matchmaking `request_id` → room code, for idempotent `CreateRoom`.
    pub queue_requests: DashMap<uuid::Uuid, String>,
    /// Party link id → room code. An entry whose room is gone counts as
    /// absent; cleanup drops it.
    pub parties: DashMap<Uuid, String>,
    /// Deploy drain (`game-admin drain on`): no new rooms, live games
    /// continue untouched.
    pub draining: std::sync::atomic::AtomicBool,
}

fn slot_account(player: Option<&Player>) -> Option<SlotAccount> {
    player.map(|p| SlotAccount {
        id: p.id,
        guest: p.guest,
    })
}

impl Lobby {
    /// Lobby backed by an in-memory ledger (nothing survives a restart).
    pub fn new(max_rooms: usize) -> Self {
        Self::with_store(
            max_rooms,
            Arc::new(Store::open_in_memory().expect("in-memory sqlite")),
        )
    }

    pub fn with_store(max_rooms: usize, store: Arc<Store>) -> Self {
        Self {
            rooms: DashMap::new(),
            sessions: DashMap::new(),
            max_rooms,
            store,
            accounts: None,
            queue_requests: DashMap::new(),
            parties: DashMap::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_draining(&self, on: bool) {
        self.draining.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Quiesced or draining: new rooms are refused with [`UPDATING`].
    pub fn refusing_new_rooms(&self) -> bool {
        self.store.is_paused() || self.is_draining()
    }

    pub fn with_accounts(mut self, accounts: Option<Arc<Accounts>>) -> Self {
        self.accounts = accounts;
        self
    }

    pub(crate) fn generate_code(&self) -> String {
        let mut rng = rand::rng();
        loop {
            let code: String = (0..ROOM_CODE_LEN)
                .map(|_| ROOM_CODE_ALPHABET[rng.random_range(0..ROOM_CODE_ALPHABET.len())] as char)
                .collect();
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// Returns `(room_code, session_token, player_index)` on success.
    pub fn create_room(
        &self,
        player_name: String,
        num_players: usize,
        rules: Option<String>,
        account: Option<&Player>,
    ) -> Result<(String, SessionToken, usize), String> {
        self.create_room_for(None, player_name, num_players, rules, account)
    }

    fn create_room_for(
        &self,
        party_id: Option<Uuid>,
        player_name: String,
        num_players: usize,
        rules: Option<String>,
        account: Option<&Player>,
    ) -> Result<(String, SessionToken, usize), String> {
        if !(2..=4).contains(&num_players) {
            return Err("Player count must be 2-4".to_string());
        }
        if self.rooms.len() >= self.max_rooms {
            return Err("Server is at maximum room capacity".to_string());
        }
        if self.refusing_new_rooms() {
            return Err(UPDATING.to_string());
        }

        let code = self.generate_code();
        let token = SessionToken::new();
        let player_index = 0;

        let name = account.map_or(player_name, |p| p.name.clone());
        let mut room = Room::new(code.clone(), name, num_players, rules);
        room.players[player_index].session_token = Some(token.clone());
        room.players[player_index].account = slot_account(account);
        room.store = Some(self.store.clone());
        room.accounts = self.accounts.clone();
        room.party_id = party_id;

        let shared = Arc::new(Mutex::new(room));
        self.rooms.insert(code.clone(), shared);
        self.sessions.insert(
            token.to_string(),
            SessionRef::Player {
                code: code.clone(),
                slot: player_index,
            },
        );

        Ok((code, token, player_index))
    }

    pub async fn join_room(
        &self,
        code: &str,
        player_name: String,
        account: Option<&Player>,
    ) -> Result<(SessionToken, usize), String> {
        let room_ref = self.rooms.get(code).ok_or("Room not found")?.clone();
        let mut room = room_ref.lock().await;

        // A signed-in player who already holds a seat gets it back (any
        // phase), e.g. from another device or after clearing storage.
        if let Some(player) = account
            && let Some((slot, token)) = room.players.iter().enumerate().find_map(|(i, p)| {
                (p.account.is_some_and(|a| a.id == player.id))
                    .then(|| p.session_token.clone())
                    .flatten()
                    .map(|t| (i, t))
            })
        {
            // Matchmaking seats start with a placeholder name.
            if room.queue.is_some() && room.phase == RoomPhase::Lobby {
                room.players[slot].name = player.name.clone();
                room.name_bots();
                room.broadcast_lobby_state();
            }
            return Ok((token, slot));
        }

        if room.phase != RoomPhase::Lobby {
            return Err("Game already started".to_string());
        }
        if room.queue.is_some() {
            return Err("Room is reserved for matched players".to_string());
        }

        let slot = room
            .next_available_slot()
            .ok_or("Room is full (all slots are taken by human players)")?;

        let token = SessionToken::new();
        let player_name = account.map_or(player_name, |p| p.name.clone());
        room.players[slot].name = player_name.clone();
        room.players[slot].account = slot_account(account);
        room.players[slot].slot_type = PlayerSlotType::Human;
        room.players[slot].session_token = Some(token.clone());
        room.players[slot].connected = false;
        room.players[slot].disconnected_at = None;
        room.name_bots();
        room.touch();

        self.sessions.insert(
            token.to_string(),
            SessionRef::Player {
                code: code.to_string(),
                slot,
            },
        );

        for (i, p) in room.players.iter().enumerate() {
            if i != slot && p.connected {
                let _ = room.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::PlayerJoined {
                        player_index: slot,
                        name: player_name.clone(),
                    },
                ));
            }
        }

        Ok((token, slot))
    }

    /// Open a party link: create its room, or join the one it already has.
    /// `held_token` is a session this browser got from the link before; if
    /// it still holds a seat in the room, that seat is returned.
    pub async fn join_party(
        &self,
        party_id: Uuid,
        player_name: String,
        held_token: Option<&str>,
        account: Option<&Player>,
    ) -> Result<PartySeat, String> {
        // The map entry stays locked while the room is created, so
        // simultaneous opens share one room.
        let code = match self.parties.entry(party_id) {
            Entry::Occupied(e) if self.rooms.contains_key(e.get()) => e.get().clone(),
            entry => {
                let (code, token, player_index) = self.create_room_for(
                    Some(party_id),
                    player_name,
                    PARTY_NUM_PLAYERS,
                    Some(PARTY_RULES.to_string()),
                    account,
                )?;
                entry.insert(code.clone());
                return Ok(PartySeat {
                    code,
                    token,
                    player_index,
                    created: true,
                });
            }
        };

        let held = match held_token {
            Some(token) => self.held_seat(&code, token, account).await?,
            None => None,
        };
        let (token, player_index) = match held {
            Some(seat) => seat,
            None => self.join_room(&code, player_name, account).await?,
        };
        Ok(PartySeat {
            code,
            token,
            player_index,
            created: false,
        })
    }

    /// The seat `token` holds in room `code`, unless it belongs to another
    /// account. Signed out, an account's seat is an error rather than `None`
    /// so its owner isn't given a second one.
    async fn held_seat(
        &self,
        code: &str,
        token: &str,
        account: Option<&Player>,
    ) -> Result<Option<(SessionToken, usize)>, String> {
        let Some(SessionRef::Player { code: held, slot }) = self.get_session(token) else {
            return Ok(None);
        };
        if held != code {
            return Ok(None);
        }
        let room = self.get_room(code).ok_or("Room not found")?;
        let room = room.lock().await;
        let Some(player) = room.players.get(slot) else {
            return Ok(None);
        };
        match (player.account, account) {
            (Some(_), None) => Err("Sign in to return to your seat".to_string()),
            (Some(owner), Some(caller)) if owner.id != caller.id => Ok(None),
            _ => Ok(player
                .session_token
                .clone()
                .filter(|t| t.as_str() == token)
                .map(|t| (t, slot))),
        }
    }

    /// Join a room as a spectator. No phase restriction — spectators can
    /// join in lobby, mid-game, or post-game. Returns the session token
    /// and the newly appended spectator index.
    pub async fn spectate_room(
        &self,
        code: &str,
        player_name: String,
        account: Option<&Player>,
    ) -> Result<(SessionToken, usize), String> {
        let room_ref = self.rooms.get(code).ok_or("Room not found")?.clone();
        let mut room = room_ref.lock().await;

        let token = SessionToken::new();
        let player_name = account.map_or(player_name, |p| p.name.clone());
        let idx = room.add_spectator_with(player_name, token.clone(), slot_account(account));

        self.sessions.insert(
            token.to_string(),
            SessionRef::Spectator {
                code: code.to_string(),
            },
        );

        Ok((token, idx))
    }

    pub fn get_session(&self, token: &str) -> Option<SessionRef> {
        self.sessions.get(token).map(|entry| entry.clone())
    }

    pub fn get_room(&self, code: &str) -> Option<SharedRoom> {
        self.rooms.get(code).map(|entry| entry.clone())
    }

    /// Lift the quiesce (optionally only generation `generation`) and credit
    /// its duration to every room's timers. Returns the pause length.
    pub async fn release_quiesce(&self, generation: Option<u64>) -> Option<Duration> {
        let q = self.store.release(generation)?;
        let paused = q
            .since
            .elapsed()
            .min(q.until.saturating_duration_since(q.since));
        let rooms: Vec<SharedRoom> = self.rooms.iter().map(|e| e.value().clone()).collect();
        for room in rooms {
            let mut guard = room.lock().await;
            guard.credit_pause(paused);
            // Push fresh deadlines so client countdowns resume correctly.
            if guard.phase == RoomPhase::InGame {
                guard.broadcast_game_state();
            }
        }
        Some(paused)
    }

    /// Remove rooms that have been idle past the configured thresholds.
    /// Uses `try_lock` to skip rooms in active use — we'd rather reap next
    /// pass than block the cleanup task on an in-flight handler.
    pub fn cleanup_stale_rooms(&self, game_over_timeout: Duration, disconnect_timeout: Duration) {
        // Reap clocks are paused during a deploy quiesce (and credited on
        // release), so nothing is reaped while paused.
        if self.store.is_paused() {
            return;
        }
        let now = Instant::now();
        let mut to_remove = Vec::new();

        // Not while going through the map: closing a game waits for the
        // database, and anyone opening a room would wait for the map.
        let rooms: Vec<(String, SharedRoom)> = self
            .rooms
            .iter()
            .map(|e| (e.key().clone(), e.value().clone()))
            .collect();
        for (code, shared) in rooms {
            if let Ok(mut room) = shared.try_lock() {
                let elapsed = now.duration_since(room.last_activity);
                let all_disconnected = room.players.iter().all(|p| !p.connected);
                let should_remove = match room.phase {
                    RoomPhase::GameOver => elapsed > game_over_timeout,
                    RoomPhase::Lobby => {
                        (all_disconnected && elapsed > disconnect_timeout)
                            || elapsed > LOBBY_IDLE_TIMEOUT
                    }
                    RoomPhase::InGame => all_disconnected && room.reap_due(disconnect_timeout),
                };
                if should_remove {
                    if room.phase == RoomPhase::InGame
                        && let Some(local_ref) = &room.local_ref
                        && let Err(e) = room.abandon_game(store::STATUS_ABANDONED)
                    {
                        tracing::warn!("Could not mark {local_ref} abandoned: {e}");
                    }
                    for p in &room.players {
                        if let Some(token) = &p.session_token {
                            self.sessions.remove(token.as_str());
                        }
                    }
                    for s in &room.spectators {
                        self.sessions.remove(s.session_token.as_str());
                    }
                    to_remove.push(code);
                }
            }
        }

        for code in to_remove {
            self.rooms.remove(&code);
            tracing::info!("Cleaned up stale room: {code}");
        }
        self.parties
            .retain(|_, code| self.rooms.contains_key(code.as_str()));
    }
}

/// Ledger items for abandoning a game mid-play: an `Unrecoverable`
/// terminal when it reports to accounts, nothing otherwise.
pub fn abandon_stages(has_ledger: bool) -> Vec<LedgerStage> {
    if has_ledger {
        vec![LedgerStage::Terminal(Terminal::Abandon {
            reason: AbandonReason::Unrecoverable,
        })]
    } else {
        Vec::new()
    }
}
