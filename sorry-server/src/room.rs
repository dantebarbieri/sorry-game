use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::Rng;
use tokio::sync::{Mutex, broadcast};

use sorry_core::{ActionNeeded, InteractiveGame, PlayerAction, PlayerId, PlayerView};
use uuid::Uuid;

use crate::accounts::{self, Accounts, SeatAccount};
use crate::messages::{LobbyPlayer, LobbySpectator, PlayerSlotType, RoomLobbyState, ServerMessage};
use crate::names;
use crate::queue::QueuedStart;
use crate::session::SessionToken;
use crate::store::{
    self, ActionRecord, FinishRecord, GameConfig, GameRoomRecord, LedgerMode, LedgerStage,
    SeatRecord, Store,
};
use crate::strategies::{available_rules, available_strategies, make_rules, make_strategy};

const LOBBY_IDLE_TIMEOUT_SECS: u64 = 30 * 60;
const BROADCAST_CAPACITY: usize = 256;
const DEFAULT_TURN_TIMER_SECS: u64 = 60;
/// How long a disconnected player keeps their lobby seat. Longer in a
/// party, where people wait with their phone locked or in another app.
const LOBBY_SEAT_GRACE: Duration = Duration::from_secs(60);
const PARTY_SEAT_GRACE: Duration = Duration::from_secs(10 * 60);

/// Error string for a commit refused because the server is quiesced for a
/// deploy. Callers turn it into `ServerMessage::Paused` and retry.
pub const PAUSED: &str = "paused";

#[derive(Debug, Clone, PartialEq)]
pub enum RoomPhase {
    Lobby,
    InGame,
    GameOver,
}

/// Target of a broadcast. Seated players are addressed individually so each
/// can receive their own redacted view; spectators share the observer view
/// and always receive the same message, so they're addressed collectively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastTarget {
    Player(usize),
    AllSpectators,
}

#[derive(Debug, Clone)]
pub struct PlayerSlot {
    pub name: String,
    pub slot_type: PlayerSlotType,
    pub session_token: Option<SessionToken>,
    pub connected: bool,
    pub disconnected_at: Option<Instant>,
    /// Accounts identity of a signed-in human (accounts mode only).
    pub account: Option<SlotAccount>,
    /// The seat's newest socket; see [`Room::open_connection`].
    pub connection: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotAccount {
    pub id: Uuid,
    pub guest: bool,
}

impl PlayerSlot {
    fn empty() -> Self {
        Self {
            name: String::new(),
            slot_type: PlayerSlotType::Empty,
            session_token: None,
            connected: false,
            disconnected_at: None,
            account: None,
            connection: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Spectator {
    pub name: String,
    pub session_token: SessionToken,
    pub connected: bool,
    pub disconnected_at: Option<Instant>,
    pub account: Option<SlotAccount>,
}

pub struct Room {
    pub code: String,
    pub phase: RoomPhase,
    pub num_players: usize,
    pub rules_name: String,
    pub creator: usize,
    pub players: Vec<PlayerSlot>,
    pub spectators: Vec<Spectator>,
    pub game: Option<InteractiveGame>,
    pub last_activity: Instant,
    pub broadcast_tx: broadcast::Sender<(BroadcastTarget, ServerMessage)>,
    pub last_winners: Vec<usize>,
    pub turn_timer_secs: Option<u64>,
    pub turn_start: Option<Instant>,
    /// Bumped whenever a new turn starts; a sleeping timeout task exits if
    /// the epoch it was scheduled for has passed.
    pub turn_epoch: u64,
    /// Durable ledger (§8.5). `None` only in unit tests that build rooms
    /// directly.
    pub store: Option<Arc<Store>>,
    /// Ledger key of the current (or last) game; assigned at `start_game`.
    pub local_ref: Option<String>,
    pub seed: u64,
    /// Every action applied to `game`, in order — replaying these from
    /// `seed` reproduces `game` exactly.
    pub action_log: Vec<PlayerAction>,
    /// Strategy names the game was created with ("Human" or bot name).
    pub game_strategy_names: Vec<String>,
    /// Ledger key of the most recent finished game, for the replay link.
    pub last_replay_ref: Option<String>,
    /// Accounts that played that game. If there are any, only they can open
    /// its replay (see [`crate::history::replay_viewers`]).
    pub last_replay_viewers: Vec<uuid::Uuid>,
    /// Accounts integration; `None` keeps the anonymous behavior.
    pub accounts: Option<Arc<Accounts>>,
    /// How the current game reports to the accounts ledger.
    pub ledger: Option<LedgerMode>,
    pub started_at: Option<i64>,
    /// Actions in the current game made by a human (history gate).
    pub human_actions: u64,
    /// `(seat, unix_at)` of seats that forfeited this game.
    pub forfeits: Vec<(usize, i64)>,
    /// Seats whose `Finished` outcome is already staged.
    pub finished_reported: Vec<usize>,
    /// Last turn-snapshot revision sent to accounts.
    pub turn_rev: u64,
    /// Set for rooms created by accounts matchmaking (§10.2).
    pub queue: Option<crate::queue::QueueInfo>,
    /// Party link that opened this room.
    pub party_id: Option<Uuid>,
    last_connection: u64,
    /// Disconnect grace before a rated forfeit; [`accounts::FORFEIT_GRACE`]
    /// outside tests.
    pub forfeit_grace: Duration,
    /// When penalties last became allowed again after an accounts outage
    /// (§8.5): forfeit and rated-reap graces restart in full from here.
    pub penalties_up_since: Option<Instant>,
    /// Penalties were seen disallowed and have not been seen allowed since.
    penalties_down: bool,
}

pub type SharedRoom = Arc<Mutex<Room>>;

impl Room {
    pub fn new(
        code: String,
        creator_name: String,
        num_players: usize,
        rules: Option<String>,
    ) -> Self {
        let (broadcast_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let rules_name = rules.unwrap_or_else(|| "Standard".to_string());

        let mut players = Vec::with_capacity(num_players);
        players.push(PlayerSlot {
            name: creator_name,
            slot_type: PlayerSlotType::Human,
            session_token: None,
            connected: false,
            disconnected_at: None,
            account: None,
            connection: 0,
        });
        for _ in 1..num_players {
            players.push(PlayerSlot::empty());
        }

        Room {
            code,
            phase: RoomPhase::Lobby,
            num_players,
            rules_name,
            creator: 0,
            players,
            spectators: Vec::new(),
            game: None,
            last_activity: Instant::now(),
            broadcast_tx,
            last_winners: Vec::new(),
            turn_timer_secs: Some(DEFAULT_TURN_TIMER_SECS),
            turn_start: None,
            turn_epoch: 0,
            store: None,
            local_ref: None,
            seed: 0,
            action_log: Vec::new(),
            game_strategy_names: Vec::new(),
            last_replay_ref: None,
            last_replay_viewers: Vec::new(),
            accounts: None,
            ledger: None,
            started_at: None,
            human_actions: 0,
            forfeits: Vec::new(),
            finished_reported: Vec::new(),
            turn_rev: 0,
            queue: None,
            party_id: None,
            last_connection: 0,
            forfeit_grace: accounts::FORFEIT_GRACE,
            penalties_up_since: None,
            penalties_down: false,
        }
    }

    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn phase_label(&self) -> &'static str {
        match self.phase {
            RoomPhase::Lobby => "lobby",
            RoomPhase::InGame => "in_game",
            RoomPhase::GameOver => "game_over",
        }
    }

    pub fn next_available_slot(&self) -> Option<usize> {
        self.players
            .iter()
            .position(|p| p.slot_type == PlayerSlotType::Empty)
            .or_else(|| {
                self.players
                    .iter()
                    .position(|p| matches!(p.slot_type, PlayerSlotType::Bot { .. }))
            })
    }

    pub fn configure_slot(&mut self, slot: usize, player_type: &str) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot configure slots during game".to_string());
        }
        if slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }

        match player_type {
            "Empty" => {
                if slot == self.creator {
                    return Err("Cannot remove the creator".to_string());
                }
                if matches!(self.players[slot].slot_type, PlayerSlotType::Human) {
                    return Err("Use KickPlayer to remove a human player".to_string());
                }
                self.players[slot] = PlayerSlot::empty();
            }
            s if s.starts_with("Bot:") => {
                let strategy = &s[4..];
                make_strategy(strategy)?;
                sorry_core::strategies::validate_table(
                    strategy,
                    self.players.len(),
                    &self.rules_name,
                )
                .map_err(|e| e.to_string())?;
                if matches!(self.players[slot].slot_type, PlayerSlotType::Human) {
                    return Err(
                        "Use KickPlayer to remove a human before assigning a bot".to_string()
                    );
                }
                // Trying another strategy keeps the seat's name.
                let name = std::mem::take(&mut self.players[slot].name);
                self.players[slot] = PlayerSlot {
                    name,
                    slot_type: PlayerSlotType::Bot {
                        strategy: strategy.to_string(),
                    },
                    session_token: None,
                    connected: false,
                    disconnected_at: None,
                    account: None,
                    connection: 0,
                };
                self.name_bots();
            }
            _ => return Err(format!("Unknown player type: {player_type}")),
        }

        self.touch();
        Ok(())
    }

    /// Give each bot a friendly name nobody else at the table has. Bots keep
    /// the name they have unless a person with the same one sits down. Bots
    /// named after their strategy are from games saved before friendly names;
    /// a bot finishing for a person who left keeps that person's name.
    pub fn name_bots(&mut self) {
        for i in 0..self.players.len() {
            let p = &self.players[i];
            let PlayerSlotType::Bot { strategy } = &p.slot_type else {
                continue;
            };
            if p.account.is_some() {
                continue;
            }
            let others: Vec<&str> = self
                .players
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, p)| p.name.as_str())
                .collect();
            let keep = !p.name.is_empty()
                && p.name != *strategy
                && p.name != format!("Bot ({strategy})")
                && !others.iter().any(|o| names::same_name(o, &p.name));
            if !keep {
                self.players[i].name = names::free_name(&others).to_string();
            }
        }
    }

    pub fn set_rules(&mut self, rules: &str) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot change rules during game".to_string());
        }
        make_rules(rules)?;
        self.rules_name = rules.to_string();
        self.touch();
        Ok(())
    }

    pub fn set_num_players(&mut self, num_players: usize) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot change player count during game".to_string());
        }
        if !(2..=4).contains(&num_players) {
            return Err("Player count must be 2-4".to_string());
        }

        if num_players > self.num_players {
            for _ in self.num_players..num_players {
                self.players.push(PlayerSlot::empty());
            }
        } else if num_players < self.num_players {
            for i in (num_players..self.num_players).rev() {
                if self.players[i].slot_type != PlayerSlotType::Empty {
                    return Err(format!(
                        "Cannot reduce to {num_players} players: slot {} is occupied",
                        i + 1
                    ));
                }
            }
            self.players.truncate(num_players);
        }

        self.num_players = num_players;
        self.touch();
        Ok(())
    }

    pub fn set_turn_timer(&mut self, secs: Option<u64>) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot change turn timer during game".to_string());
        }
        if matches!(secs, Some(0)) {
            return Err("Turn timer must be positive".to_string());
        }
        self.turn_timer_secs = secs;
        self.touch();
        Ok(())
    }

    pub fn kick_player(&mut self, slot: usize) -> Result<Option<String>, String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot kick players during game".to_string());
        }
        if slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }
        if slot == self.creator {
            return Err("Cannot kick the room creator".to_string());
        }
        if self.players[slot].slot_type == PlayerSlotType::Empty {
            return Err("Slot is already empty".to_string());
        }

        let token = self.players[slot]
            .session_token
            .as_ref()
            .map(|t| t.to_string());

        let _ = self.broadcast_tx.send((
            BroadcastTarget::Player(slot),
            ServerMessage::Kicked {
                reason: "You were kicked by the room host".to_string(),
            },
        ));

        self.players[slot] = PlayerSlot::empty();
        self.touch();
        Ok(token)
    }

    pub fn promote_host(&mut self, slot: usize) -> Result<(), String> {
        if slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }
        if !matches!(self.players[slot].slot_type, PlayerSlotType::Human) {
            return Err("Can only promote human players".to_string());
        }
        self.creator = slot;
        self.touch();
        Ok(())
    }

    /// After the creator disconnects, pick a still-connected human host.
    /// Returns `true` if the creator slot changed.
    pub fn auto_promote_host(&mut self) -> bool {
        if self.players[self.creator].connected {
            return false;
        }
        for i in 0..self.num_players {
            if i != self.creator
                && self.players[i].connected
                && matches!(self.players[i].slot_type, PlayerSlotType::Human)
            {
                self.creator = i;
                self.touch();
                return true;
            }
        }
        false
    }

    /// Note a new socket for `slot` and return its id.
    pub fn open_connection(&mut self, slot: usize) -> u64 {
        self.last_connection += 1;
        self.players[slot].connection = self.last_connection;
        self.last_connection
    }

    /// A party player already reconnected on a newer socket, so losing this
    /// one doesn't make them absent. A phone's old socket can linger here
    /// long after it woke up and opened another.
    pub fn connection_replaced(&self, slot: usize, connection: u64) -> bool {
        self.party_id.is_some()
            && self
                .players
                .get(slot)
                .is_none_or(|p| p.connection != connection)
    }

    /// The host dropped at least `timeout` ago and hasn't come back.
    pub fn host_away_for(&self, timeout: Duration) -> bool {
        self.players[self.creator]
            .disconnected_at
            .is_some_and(|at| at.elapsed() >= timeout)
    }

    pub fn lobby_seat_grace(&self) -> Duration {
        if self.party_id.is_some() {
            PARTY_SEAT_GRACE
        } else {
            LOBBY_SEAT_GRACE
        }
    }

    /// Show a party's lobby who is here now; the host may need to replace
    /// someone who is away.
    pub fn broadcast_party_lobby(&self) {
        if self.party_id.is_some() && self.phase == RoomPhase::Lobby {
            self.broadcast_lobby_state();
        }
    }

    /// Reclaim human slots whose occupant has been disconnected longer than
    /// `timeout`. Returns `(slot, session_token)` pairs so the lobby can
    /// expire their sessions.
    pub fn auto_kick_disconnected(&mut self, timeout: Duration) -> Vec<(usize, Option<String>)> {
        // Don't reap mid-game; the game state would become inconsistent.
        // Matchmaking seats stay reserved until the join deadline.
        if self.phase != RoomPhase::Lobby || self.queue.is_some() {
            return Vec::new();
        }
        let mut kicked = Vec::new();
        for i in 0..self.num_players {
            if i == self.creator {
                continue;
            }
            if let Some(dc_at) = self.players[i].disconnected_at
                && dc_at.elapsed() >= timeout
                && matches!(self.players[i].slot_type, PlayerSlotType::Human)
            {
                let token = self.players[i]
                    .session_token
                    .as_ref()
                    .map(|t| t.to_string());
                let _ = self.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::Kicked {
                        reason: "Disconnected for too long".to_string(),
                    },
                ));
                self.players[i] = PlayerSlot::empty();
                kicked.push((i, token));
            }
        }
        if !kicked.is_empty() {
            self.touch();
        }
        kicked
    }

    /// Reap spectators whose disconnect exceeds `timeout`. Returns the
    /// session tokens to expire. Safe to call in any phase (spectators can
    /// come and go freely).
    pub fn auto_kick_disconnected_spectators(&mut self, timeout: Duration) -> Vec<String> {
        let mut expired: Vec<(usize, String)> = Vec::new();
        for (i, s) in self.spectators.iter().enumerate() {
            if let Some(dc_at) = s.disconnected_at
                && dc_at.elapsed() >= timeout
            {
                expired.push((i, s.session_token.to_string()));
            }
        }
        // Remove highest-index-first so earlier indices stay valid.
        for (i, _) in expired.iter().rev() {
            self.spectators.remove(*i);
        }
        if !expired.is_empty() {
            self.touch();
        }
        expired.into_iter().map(|(_, t)| t).collect()
    }

    pub fn all_slots_filled(&self) -> bool {
        self.players
            .iter()
            .all(|p| p.slot_type != PlayerSlotType::Empty)
    }

    pub fn start_game(&mut self) -> Result<(), String> {
        self.start_game_with(None)
    }

    /// Start a game. `queued` carries a matchmaking open that accounts has
    /// already acknowledged: its ledger entry exists, so no `Open` is staged
    /// and the host-room eligibility rules don't apply.
    pub fn start_game_with(&mut self, queued: Option<QueuedStart>) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Game already started".to_string());
        }
        if !self.all_slots_filled() {
            return Err("Not all player slots are filled".to_string());
        }

        let rules = make_rules(&self.rules_name)?;
        // strategy_names carry "Human" or the bot's strategy name — useful for
        // replay/debug via GameHistory.strategy_names.
        let strategy_names: Vec<String> = self
            .players
            .iter()
            .map(|p| match &p.slot_type {
                PlayerSlotType::Human => "Human".to_string(),
                PlayerSlotType::Bot { strategy } => strategy.clone(),
                PlayerSlotType::Empty => "Empty".to_string(),
            })
            .collect();
        let seed: u64 = match &queued {
            Some(q) => q.seed,
            None => rand::rng().random(),
        };

        let ledger_seats: Vec<Option<SeatAccount>> =
            self.players.iter().map(|p| self.seat_account(p)).collect();
        let ledger = if queued.is_some() {
            None
        } else if self.accounts.is_some() {
            accounts::ledger_mode(&self.rules_name, &ledger_seats)
                .map(|m| (m, ledger_seats.into_iter().flatten().collect::<Vec<_>>()))
        } else {
            None
        };

        let game = InteractiveGame::new_with_strategy_names(rules, strategy_names.clone(), seed)
            .map_err(|e| e.to_string())?;

        let local_uuid = queued.as_ref().map_or_else(Uuid::new_v4, |q| q.local_ref);
        let local_ref = local_uuid.to_string();
        let prev_ledger = (self.ledger, self.started_at);
        self.ledger = match &queued {
            Some(q) => Some(q.mode),
            None => ledger.as_ref().map(|(m, _)| *m),
        };
        self.started_at = Some(game_accounts::client::unix_now());
        self.human_actions = 0;
        self.forfeits.clear();
        self.finished_reported.clear();
        if let Some(store) = &self.store {
            let config = self.game_config(seed, &strategy_names);
            let stages: Vec<LedgerStage> = match &ledger {
                Some((mode, seats)) => vec![LedgerStage::Open(Box::new(accounts::open_match(
                    local_uuid,
                    *mode,
                    &self.code,
                    seats,
                    self.turn_timer_secs,
                    // The party link is a way into the room; keep it here.
                    serde_json::to_value(GameConfig {
                        party_id: None,
                        ..config.clone()
                    })
                    .unwrap_or_default(),
                )))],
                None => Vec::new(),
            };
            let rec = GameRoomRecord {
                local_ref: local_ref.clone(),
                room_code: self.code.clone(),
                seats: self.seat_records(),
                config,
                rules_rev: sorry_core::RULES_REV,
                engine_build: store::engine_build(),
            };
            if let Err(e) = store.create_game(&rec, &stages) {
                (self.ledger, self.started_at) = prev_ledger;
                return Err(if store::is_paused_error(&e) {
                    PAUSED.to_string()
                } else {
                    format!("Could not record game: {e}")
                });
            }
        }

        self.game = Some(game);
        self.seed = seed;
        self.local_ref = Some(local_ref);
        self.action_log.clear();
        self.game_strategy_names = strategy_names;
        self.phase = RoomPhase::InGame;
        self.last_winners.clear();
        self.touch();
        self.reset_turn_start();
        Ok(())
    }

    /// Each seat's accounts identity: the signed-in human, or the bot
    /// account for the seat's strategy. All `None` without accounts.
    fn seat_account(&self, p: &PlayerSlot) -> Option<SeatAccount> {
        let accounts = self.accounts.as_ref()?;
        match &p.slot_type {
            PlayerSlotType::Human => p.account.map(|a| SeatAccount {
                account_id: a.id,
                bot: false,
                guest: a.guest,
            }),
            PlayerSlotType::Bot { strategy } => {
                // A forfeited human keeps their account on the seat.
                if let Some(a) = p.account {
                    return Some(SeatAccount {
                        account_id: a.id,
                        bot: false,
                        guest: a.guest,
                    });
                }
                accounts.bot_account(strategy).map(|id| SeatAccount {
                    account_id: id,
                    bot: true,
                    guest: false,
                })
            }
            PlayerSlotType::Empty => None,
        }
    }

    pub fn seat_records(&self) -> Vec<SeatRecord> {
        self.players
            .iter()
            .map(|p| SeatRecord {
                name: p.name.clone(),
                kind: match &p.slot_type {
                    PlayerSlotType::Human => "Human".to_string(),
                    PlayerSlotType::Bot { .. } => "Bot".to_string(),
                    PlayerSlotType::Empty => "Empty".to_string(),
                },
                bot_strategy: match &p.slot_type {
                    PlayerSlotType::Bot { strategy } => Some(strategy.clone()),
                    _ => None,
                },
                session_token: p.session_token.as_ref().map(|t| t.to_string()),
                account_id: self.seat_account(p).map(|a| a.account_id),
                guest: p.account.is_some_and(|a| a.guest),
            })
            .collect()
    }

    fn game_config(&self, seed: u64, strategy_names: &[String]) -> GameConfig {
        GameConfig {
            seed,
            rules: self.rules_name.clone(),
            num_players: self.num_players,
            creator: self.creator,
            turn_timer_secs: self.turn_timer_secs,
            strategy_names: strategy_names.to_vec(),
            ledger: self.ledger,
            started_at: self.started_at,
            forfeits: self.forfeits.clone(),
            finished_reported: self.finished_reported.clone(),
            human_actions: self.human_actions,
            seat_sides: None,
            party_id: self.party_id,
        }
    }

    /// Apply `action` and durably record it before anyone is told about it.
    /// If the ledger write fails the game is rolled back to its prior state
    /// and the action is rejected.
    fn commit_action(
        &mut self,
        actor: usize,
        action: PlayerAction,
        human: bool,
    ) -> Result<(), String> {
        if self.is_paused() {
            return Err(PAUSED.to_string());
        }
        let game = self.game.as_mut().ok_or("No active game")?;
        game.apply_action(action.clone())
            .map_err(|e| e.to_string())?;
        self.action_log.push(action.clone());
        if human {
            self.human_actions += 1;
        }

        let (Some(store), Some(local_ref)) = (self.store.clone(), self.local_ref.clone()) else {
            return Ok(());
        };
        match self.persist_last_action(&store, &local_ref, actor, &action) {
            Ok(finished_reported) => {
                self.finished_reported = finished_reported;
                Ok(())
            }
            Err(e) => {
                let paused = e == PAUSED;
                if !paused {
                    tracing::error!(room = %self.code, %local_ref, "ledger write failed: {e}");
                }
                self.action_log.pop();
                if human {
                    self.human_actions -= 1;
                }
                let rules = make_rules(&self.rules_name)?;
                self.game = Some(
                    InteractiveGame::replay(
                        rules,
                        self.game_strategy_names.clone(),
                        self.seed,
                        &self.action_log,
                    )
                    .map_err(|e| e.to_string())?,
                );
                if paused {
                    return Err(PAUSED.to_string());
                }
                Err("Server could not save the move; please retry".to_string())
            }
        }
    }

    /// Ledger items implied by the game's state after the latest action:
    /// `Finished` outcomes for new finishers (rated), and the terminal at
    /// game over. Returns the stages and the updated finished list.
    fn ledger_stages(&self, game: &InteractiveGame) -> (Vec<LedgerStage>, Vec<usize>) {
        let mut reported = self.finished_reported.clone();
        let Some(mode) = self.ledger else {
            return (Vec::new(), reported);
        };
        let now = game_accounts::client::unix_now();
        let mut stages = Vec::new();
        let forfeited = |s: usize| self.forfeits.iter().any(|(f, _)| *f == s);
        match game.action_needed() {
            ActionNeeded::GameOver {
                truncated: true, ..
            } => {
                stages.push(LedgerStage::Terminal(
                    game_accounts::protocol::Terminal::Abandon {
                        reason: game_accounts::protocol::AbandonReason::Unrecoverable,
                    },
                ));
            }
            ActionNeeded::GameOver { winners, .. } => {
                let order: Vec<usize> = winners.iter().map(|p| p.0 as usize).collect();
                let placements = accounts::placements(self.num_players, &order, &self.forfeits);
                if mode == LedgerMode::Rated
                    && let Some(seats) = self
                        .players
                        .iter()
                        .map(|p| self.seat_account(p))
                        .collect::<Option<Vec<_>>>()
                    && let Err(e) = accounts::validate_rated_result(
                        &seats,
                        &self.finished_reported,
                        &self.forfeits,
                        &placements,
                    )
                {
                    tracing::error!(room = %self.code, "rated result failed validation: {e}");
                    stages.push(LedgerStage::Terminal(
                        game_accounts::protocol::Terminal::Abandon {
                            reason: game_accounts::protocol::AbandonReason::Unrecoverable,
                        },
                    ));
                    return (stages, reported);
                }
                stages.push(LedgerStage::Terminal(accounts::result_terminal(
                    placements,
                    self.started_at.unwrap_or(now),
                    now,
                    self.action_log.len() as u64,
                )));
            }
            _ if mode == LedgerMode::Rated => {
                let finishers: Vec<usize> = game
                    .history()
                    .winners
                    .iter()
                    .map(|p| p.0 as usize)
                    .filter(|s| !forfeited(*s))
                    .collect();
                for (place, seat) in finishers.iter().enumerate() {
                    if !reported.contains(seat) {
                        reported.push(*seat);
                        stages.push(LedgerStage::Outcome(game_accounts::protocol::SeatOutcome {
                            seat: *seat as u16,
                            kind: game_accounts::protocol::OutcomeKind::Finished,
                            place: Some(place as u16 + 1),
                            at: now,
                        }));
                    }
                }
            }
            _ => {}
        }
        (stages, reported)
    }

    fn persist_last_action(
        &self,
        store: &Store,
        local_ref: &str,
        actor: usize,
        action: &PlayerAction,
    ) -> Result<Vec<usize>, String> {
        let game = self.game.as_ref().ok_or("No active game")?;
        let rec = ActionRecord {
            idx: (self.action_log.len() - 1) as u64,
            actor_seat: actor,
            action_json: serde_json::to_string(action).map_err(|e| e.to_string())?,
            state_hash: game.state_hash(),
        };
        let (mut stages, reported) = self.ledger_stages(game);
        let mut config = self.game_config(self.seed, &self.game_strategy_names);
        config.finished_reported = reported.clone();
        let bundle_json = if matches!(game.action_needed(), ActionNeeded::GameOver { .. }) {
            Some(self.build_bundle_json()?)
        } else {
            None
        };
        if let Some(bundle) = &bundle_json
            && let Some(stage) = self.history_stage(&config, false, Some(bundle))
        {
            stages.push(stage);
        }
        let finish = bundle_json.as_deref().map(|b| FinishRecord {
            replay_format: sorry_core::REPLAY_FORMAT,
            rules_rev: sorry_core::RULES_REV,
            bundle_json: b,
        });
        store
            .append_action(local_ref, &rec, &config, finish, &stages)
            .map_err(|e| {
                if store::is_paused_error(&e) {
                    PAUSED.to_string()
                } else {
                    e.to_string()
                }
            })?;
        Ok(reported)
    }

    /// History report for the current game as a ledger stage, or `None`
    /// when it is not reported (no accounts, no human action, no full
    /// account seated). `bundle` is the stored replay, if any.
    fn history_stage(
        &self,
        config: &GameConfig,
        abandoned: bool,
        bundle: Option<&[u8]>,
    ) -> Option<LedgerStage> {
        self.accounts.as_ref()?;
        let now = game_accounts::client::unix_now();
        let seats = self.seat_records();
        crate::history::build_report(crate::history::HistoryInput {
            seats: &seats,
            config,
            game: self.game.as_ref(),
            moves: self.action_log.len() as u64,
            abandoned,
            replay: bundle.map_or_else(game_accounts::protocol::ReplayRef::unavailable, |b| {
                crate::history::replay_ref(b, now)
            }),
            ended_at: now,
        })
        .map(|r| LedgerStage::History(Box::new(r)))
    }

    /// Record an in-progress game as ended without a result (`status`,
    /// e.g. reaped): writes a replay bundle when actions were taken, stages
    /// the ledger abandon and the history report, in one transaction.
    pub fn abandon_game(&self, status: &str) -> Result<(), String> {
        let (Some(store), Some(local_ref)) = (&self.store, &self.local_ref) else {
            return Ok(());
        };
        let bundle = if self.action_log.is_empty() {
            None
        } else {
            self.build_bundle_json()
                .inspect_err(|e| tracing::warn!(%local_ref, "could not build replay: {e}"))
                .ok()
        };
        let mut stages = crate::lobby::abandon_stages(self.ledger.is_some());
        let config = self.game_config(self.seed, &self.game_strategy_names);
        if let Some(stage) = self.history_stage(&config, true, bundle.as_deref()) {
            stages.push(stage);
        }
        let finish = bundle.as_deref().map(|b| FinishRecord {
            replay_format: sorry_core::REPLAY_FORMAT,
            rules_rev: sorry_core::RULES_REV,
            bundle_json: b,
        });
        store
            .end_game_with(local_ref, status, finish, &stages)
            .map_err(|e| e.to_string())
    }

    fn build_bundle_json(&self) -> Result<Vec<u8>, String> {
        let rules = make_rules(&self.rules_name)?;
        let meta = sorry_core::ReplayMeta {
            variant: None,
            engine_build: store::engine_build(),
            config: serde_json::json!({
                "rules": self.rules_name,
                "num_players": self.num_players,
                "turn_timer_secs": self.turn_timer_secs,
            }),
            seats: self
                .players
                .iter()
                .map(|p| {
                    let bot = match &p.slot_type {
                        PlayerSlotType::Bot { strategy } => Some(strategy.clone()),
                        _ => None,
                    };
                    let account = self.seat_account(p).map(|a| a.account_id.to_string());
                    (p.name.clone(), account, bot)
                })
                .collect(),
        };
        let bundle = sorry_core::build_replay_bundle(
            rules,
            self.game_strategy_names.clone(),
            self.seed,
            &self.action_log,
            meta,
        )
        .map_err(|e| e.to_string())?;
        serde_json::to_vec(&bundle).map_err(|e| e.to_string())
    }

    pub fn play_again(&mut self) -> Result<(), String> {
        if self.phase != RoomPhase::GameOver {
            return Err("Game is not over".to_string());
        }
        self.game = None;
        self.phase = RoomPhase::Lobby;
        self.turn_start = None;
        self.restore_forfeited_seats();
        self.touch();
        Ok(())
    }

    /// Back in the lobby, seats a bot took over after a forfeit return to
    /// their signed-in owner.
    fn restore_forfeited_seats(&mut self) {
        for (seat, _) in std::mem::take(&mut self.forfeits) {
            if let Some(p) = self.players.get_mut(seat)
                && p.account.is_some()
                && matches!(p.slot_type, PlayerSlotType::Bot { .. })
            {
                p.slot_type = PlayerSlotType::Human;
            }
        }
        self.finished_reported.clear();
    }

    /// Seat of a disconnected human whose turn it is in a rated game,
    /// whatever the accounts health.
    pub fn rated_disconnected_turn(&self) -> Option<usize> {
        if self.ledger != Some(LedgerMode::Rated) || self.phase != RoomPhase::InGame {
            return None;
        }
        let seat = self.current_player_index()?;
        let p = &self.players[seat];
        (matches!(p.slot_type, PlayerSlotType::Human) && !p.connected).then_some(seat)
    }

    /// Whether the accounts ledger may record a penalty now (§8.5). Rooms
    /// without accounts never penalize.
    pub fn penalties_allowed(&self) -> bool {
        self.accounts
            .as_ref()
            .is_some_and(|a| a.penalties_allowed())
    }

    /// Sample accounts health; on the transition back to allowed, record
    /// it so graces restart in full (§8.5). Returns whether penalties are
    /// allowed now.
    pub fn observe_penalty_health(&mut self) -> bool {
        let allowed = self.penalties_allowed();
        if !allowed {
            self.penalties_down = true;
        } else if self.penalties_down {
            self.penalties_down = false;
            self.penalties_up_since = Some(Instant::now());
        }
        allowed
    }

    /// Start of a penalty grace that began at `start`: never before the
    /// last recovery of accounts health.
    fn penalty_grace_start(&self, start: Instant) -> Instant {
        self.penalties_up_since.map_or(start, |t| t.max(start))
    }

    /// Seat whose rated forfeit (§9.3) is pending: the current player is a
    /// disconnected human in a rated game while penalties are allowed. The
    /// turn timer does not autoplay for them; they get the forfeit grace
    /// to come back instead. While penalties are not allowed the timer
    /// autoplays their turns and nothing is recorded; they stay the rated
    /// participant for their seat.
    pub fn forfeit_pending(&self) -> Option<usize> {
        if self.penalties_down || !self.penalties_allowed() {
            return None;
        }
        self.rated_disconnected_turn()
    }

    /// Seat that has used up its forfeit grace on its own turn. The grace
    /// runs from the later of the disconnect, the turn start and the last
    /// recovery of accounts health.
    pub fn forfeit_due(&self) -> Option<usize> {
        let seat = self.forfeit_pending()?;
        let gone = self.players[seat].disconnected_at?;
        let since = self.turn_start.map_or(gone, |t| t.max(gone));
        let since = self.penalty_grace_start(since);
        (self.active_elapsed(since) >= self.forfeit_grace).then_some(seat)
    }

    /// Whether the reaper may abandon this in-game room now, given it has
    /// been idle since `last_activity` with everyone disconnected. A rated
    /// reap reports a result, so it is gated on penalties being allowed,
    /// and its grace restarts in full on recovery (§8.5). Casual and
    /// anonymous rooms are not gated.
    pub fn reap_due(&mut self, timeout: Duration) -> bool {
        if self.ledger == Some(LedgerMode::Rated) {
            if !self.observe_penalty_health() {
                return false;
            }
            let since = self.penalty_grace_start(self.last_activity);
            return since.elapsed() > timeout;
        }
        self.last_activity.elapsed() > timeout
    }

    /// Apply a due forfeit: stage a `Disconnect` outcome, and hand the seat
    /// to a bot for the rest of the game. Returns the forfeited seat.
    pub fn forfeit_if_due(&mut self) -> Result<Option<usize>, String> {
        // Health is checked in the same step that records the outcome.
        self.observe_penalty_health();
        let Some(seat) = self.forfeit_due() else {
            return Ok(None);
        };
        let now = game_accounts::client::unix_now();
        let prev_slot = self.players[seat].slot_type.clone();
        self.players[seat].slot_type = PlayerSlotType::Bot {
            strategy: accounts::TAKEOVER_STRATEGY.to_string(),
        };
        self.forfeits.push((seat, now));
        if let (Some(store), Some(local_ref)) = (&self.store, &self.local_ref) {
            let config = self.game_config(self.seed, &self.game_strategy_names);
            let outcome = LedgerStage::Outcome(game_accounts::protocol::SeatOutcome {
                seat: seat as u16,
                kind: game_accounts::protocol::OutcomeKind::Disconnect,
                place: None,
                at: now,
            });
            if let Err(e) = store.stage(local_ref, &config, &self.seat_records(), &[outcome]) {
                self.players[seat].slot_type = prev_slot;
                self.forfeits.pop();
                return Err(if store::is_paused_error(&e) {
                    PAUSED.to_string()
                } else {
                    format!("Could not record forfeit: {e}")
                });
            }
        }
        tracing::info!(room = %self.code, seat, "rated forfeit; bot takes over");
        self.reset_turn_start();
        self.touch();
        Ok(Some(seat))
    }

    pub fn return_to_lobby(&mut self) -> Result<(), String> {
        if self.phase != RoomPhase::GameOver {
            return Err("Game is not over".to_string());
        }
        self.game = None;
        self.phase = RoomPhase::Lobby;
        self.turn_start = None;
        self.restore_forfeited_seats();
        self.touch();
        Ok(())
    }

    /// `PlayerId` of the player whose turn it is, if any.
    pub fn current_player_index(&self) -> Option<usize> {
        let game = self.game.as_ref()?;
        match game.action_needed() {
            ActionNeeded::GameOver { .. } => None,
            ActionNeeded::ChooseCard { player, .. } | ActionNeeded::ChooseMove { player, .. } => {
                Some(player.0 as usize)
            }
        }
    }

    pub fn is_current_player_bot(&self) -> bool {
        match self.current_player_index() {
            Some(idx) => matches!(self.players[idx].slot_type, PlayerSlotType::Bot { .. }),
            None => false,
        }
    }

    pub fn apply_human_action(
        &mut self,
        player_index: usize,
        action: PlayerAction,
    ) -> Result<(), String> {
        {
            let game = self.game.as_ref().ok_or("No active game")?;
            match game.action_needed() {
                ActionNeeded::GameOver { .. } => {
                    return Err("Game is over".to_string());
                }
                ActionNeeded::ChooseCard { player, .. }
                | ActionNeeded::ChooseMove { player, .. } => {
                    if player.0 as usize != player_index {
                        return Err(format!(
                            "Not your turn: expected player {}, got {player_index}",
                            player.0
                        ));
                    }
                }
            }
        }
        if !matches!(
            self.players.get(player_index).map(|p| &p.slot_type),
            Some(PlayerSlotType::Human)
        ) {
            return Err("A bot has taken over this seat".to_string());
        }
        self.commit_action(player_index, action, true)?;
        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok(())
    }

    pub fn apply_bot_action(&mut self) -> Result<(usize, PlayerAction), String> {
        let (current, action) = {
            let game = self.game.as_ref().ok_or("No active game")?;
            let current = match game.action_needed() {
                ActionNeeded::ChooseCard { player, .. }
                | ActionNeeded::ChooseMove { player, .. } => player.0 as usize,
                ActionNeeded::GameOver { .. } => return Err("Game is over".to_string()),
            };
            let strategy_name = match &self.players[current].slot_type {
                PlayerSlotType::Bot { strategy } => strategy.clone(),
                _ => return Err("Current player is not a bot".to_string()),
            };
            let strategy = make_strategy(&strategy_name)?;
            let action = game
                .get_bot_action(strategy.as_ref())
                .map_err(|e| e.to_string())?;
            (current, action)
        };
        self.commit_action(current, action.clone(), false)?;
        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok((current, action))
    }

    fn check_game_over(&mut self) {
        if let Some(game) = &self.game
            && let ActionNeeded::GameOver { winners, .. } = game.action_needed()
        {
            self.phase = RoomPhase::GameOver;
            self.last_winners = winners.iter().map(|p| p.0 as usize).collect();
            self.turn_start = None;
            if self.store.is_some() {
                self.last_replay_ref = self.local_ref.clone();
                self.last_replay_viewers = self
                    .players
                    .iter()
                    .filter_map(|p| p.account.map(|a| a.id))
                    .collect();
            }
        }
    }

    pub fn reset_turn_start(&mut self) {
        self.turn_epoch += 1;
        if self.turn_timer_secs.is_none() || self.phase != RoomPhase::InGame {
            self.turn_start = None;
            return;
        }
        match self.current_player_index() {
            Some(idx) if matches!(self.players[idx].slot_type, PlayerSlotType::Human) => {
                self.turn_start = Some(Instant::now());
            }
            _ => self.turn_start = None,
        }
        self.send_turn_snapshot();
    }

    /// Report whose turn it is to accounts (§10.2 turn snapshots), so the
    /// "your turn" indicators and presence stay current. Best effort; the
    /// client resends the latest snapshot after a restart.
    fn send_turn_snapshot(&mut self) {
        let (Some(accounts), Some(_), Some(local_ref), Some(seat)) = (
            self.accounts.clone(),
            self.ledger,
            self.local_ref
                .as_deref()
                .and_then(|r| r.parse::<Uuid>().ok()),
            self.current_player_index(),
        ) else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        // Wall-clock revs stay monotonic across restarts, where the client
        // would otherwise reject a reused rev with a different body.
        self.turn_rev = (self.turn_rev + 1).max(now_ms);
        let deadline = self
            .turn_remaining()
            .map(|left| game_accounts::client::unix_now() + left.as_secs() as i64);
        let state = game_accounts::protocol::TurnState {
            rev: self.turn_rev,
            to_move: vec![seat as u16],
            deadline,
        };
        let code = self.code.clone();
        handle.spawn(async move {
            if let Err(e) = accounts.client.turn(local_ref, state).await {
                tracing::debug!(room = %code, "turn snapshot not sent: {e}");
            }
        });
    }

    pub fn turn_deadline_secs(&self) -> Option<u64> {
        self.turn_remaining().map(|d| d.as_secs())
    }

    /// Time left on the current human's turn timer, excluding any time the
    /// server has spent quiesced. `None` when no timer is running.
    pub fn turn_remaining(&self) -> Option<Duration> {
        let timer = Duration::from_secs(self.turn_timer_secs?);
        let start = self.turn_start?;
        Some(timer.saturating_sub(self.active_elapsed(start)))
    }

    pub fn is_paused(&self) -> bool {
        self.store.as_ref().is_some_and(|s| s.is_paused())
    }

    /// Time since `start` minus the part of an ongoing quiesce after it, so
    /// timers freeze while paused. Completed pauses are credited by
    /// [`Room::credit_pause`].
    pub fn active_elapsed(&self, start: Instant) -> Duration {
        let elapsed = start.elapsed();
        match self.store.as_ref().and_then(|s| s.unreleased_quiesce()) {
            Some(q) => {
                let from = q.since.max(start);
                let to = q.until.min(Instant::now());
                elapsed.saturating_sub(to.saturating_duration_since(from))
            }
            None => elapsed,
        }
    }

    /// Credit a finished quiesce of length `paused` like downtime: shift the
    /// turn timer, disconnect grace and idle clocks forward so the pause
    /// counts against nobody.
    pub fn credit_pause(&mut self, paused: Duration) {
        let shift = |t: &mut Instant| *t = (*t + paused).min(Instant::now());
        if let Some(t) = self.turn_start.as_mut() {
            shift(t);
        }
        shift(&mut self.last_activity);
        if let Some(t) = self.penalties_up_since.as_mut() {
            shift(t);
        }
        for p in &mut self.players {
            if let Some(t) = p.disconnected_at.as_mut() {
                shift(t);
            }
        }
        for s in &mut self.spectators {
            if let Some(t) = s.disconnected_at.as_mut() {
                shift(t);
            }
        }
    }

    /// If the current human's turn has exceeded the timer, pick a random legal
    /// action and apply it. Returns the applied `(player, action)` when a
    /// timeout fired.
    pub fn check_turn_timeout(&mut self) -> Result<Option<(usize, PlayerAction)>, String> {
        match self.turn_remaining() {
            Some(left) if left.is_zero() => {}
            _ => return Ok(None),
        }
        if self.forfeit_pending().is_some() {
            return Ok(None);
        }

        let (current, action) = {
            let game = self.game.as_ref().ok_or("No active game")?;
            let current = match game.action_needed() {
                ActionNeeded::ChooseCard { player, .. }
                | ActionNeeded::ChooseMove { player, .. } => player.0 as usize,
                ActionNeeded::GameOver { .. } => return Ok(None),
            };
            // Pull a random move from the RandomStrategy, same as skyjo.
            let strategy = sorry_core::RandomStrategy;
            let action = game.get_bot_action(&strategy).map_err(|e| e.to_string())?;
            (current, action)
        };
        self.commit_action(current, action.clone(), false)?;

        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok(Some((current, action)))
    }

    pub fn player_view(&self, viewer: usize) -> Option<PlayerView> {
        let game = self.game.as_ref()?;
        Some(game.get_player_view(PlayerId(viewer as u8)))
    }

    pub fn lobby_state(&self) -> RoomLobbyState {
        let players: Vec<LobbyPlayer> = self
            .players
            .iter()
            .enumerate()
            .map(|(i, p)| LobbyPlayer {
                slot: i,
                name: p.name.clone(),
                player_type: p.slot_type.clone(),
                taken_over: self.forfeits.iter().any(|(seat, _)| *seat == i),
                connected: p.connected,
                disconnect_secs: p.disconnected_at.map(|t| t.elapsed().as_secs()),
            })
            .collect();

        let spectators: Vec<LobbySpectator> = self
            .spectators
            .iter()
            .enumerate()
            .map(|(i, s)| LobbySpectator {
                idx: i,
                name: s.name.clone(),
                connected: s.connected,
                disconnect_secs: s.disconnected_at.map(|t| t.elapsed().as_secs()),
            })
            .collect();

        let idle_timeout_secs = if self.phase == RoomPhase::Lobby {
            Some(LOBBY_IDLE_TIMEOUT_SECS.saturating_sub(self.last_activity.elapsed().as_secs()))
        } else {
            None
        };

        RoomLobbyState {
            room_code: self.code.clone(),
            phase: self.phase_label().to_string(),
            players,
            spectators,
            num_players: self.num_players,
            rules: self.rules_name.clone(),
            creator: self.creator,
            available_strategies: available_strategies(),
            available_rules: available_rules(),
            idle_timeout_secs,
            turn_timer_secs: self.turn_timer_secs,
            last_winners: self.last_winners.clone(),
            last_replay_ref: self.last_replay_ref.clone(),
            last_replay_seats: self.last_replay_seats(),
            ledger: self.ledger,
            queue: self.queue.as_ref().map(|q| q.status.label().to_string()),
        }
    }

    /// Seats now held by someone who can open the last game's replay, or
    /// `None` when it isn't limited to accounts.
    fn last_replay_seats(&self) -> Option<Vec<usize>> {
        let viewers = &self.last_replay_viewers;
        (!viewers.is_empty()).then(|| {
            (0..self.players.len())
                .filter(|&i| {
                    self.players[i]
                        .account
                        .is_some_and(|a| viewers.contains(&a.id))
                })
                .collect()
        })
    }

    pub fn broadcast_lobby_state(&self) {
        let state = self.lobby_state();
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected {
                let _ = self.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::RoomState {
                        state: state.clone(),
                    },
                ));
            }
        }
        if self.spectators.iter().any(|s| s.connected) {
            let _ = self.broadcast_tx.send((
                BroadcastTarget::AllSpectators,
                ServerMessage::RoomState { state },
            ));
        }
    }

    pub fn broadcast_game_state(&self) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };
        let deadline = self.turn_deadline_secs();
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_view(PlayerId(i as u8));
                let _ = self.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::GameState {
                        state,
                        turn_deadline_secs: deadline,
                    },
                ));
            }
        }
        if self.spectators.iter().any(|s| s.connected) {
            let state = game.get_observer_view();
            let _ = self.broadcast_tx.send((
                BroadcastTarget::AllSpectators,
                ServerMessage::GameState {
                    state,
                    turn_deadline_secs: deadline,
                },
            ));
        }
    }

    pub fn broadcast_action(&self, player: usize, action: &PlayerAction, is_bot: bool) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };
        let deadline = self.turn_deadline_secs();
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_view(PlayerId(i as u8));
                let msg = if is_bot {
                    ServerMessage::BotAction {
                        player,
                        action: action.clone(),
                        state,
                        turn_deadline_secs: deadline,
                    }
                } else {
                    ServerMessage::ActionApplied {
                        player,
                        action: action.clone(),
                        state,
                        turn_deadline_secs: deadline,
                    }
                };
                let _ = self.broadcast_tx.send((BroadcastTarget::Player(i), msg));
            }
        }
        if self.spectators.iter().any(|s| s.connected) {
            let state = game.get_observer_view();
            let msg = if is_bot {
                ServerMessage::BotAction {
                    player,
                    action: action.clone(),
                    state,
                    turn_deadline_secs: deadline,
                }
            } else {
                ServerMessage::ActionApplied {
                    player,
                    action: action.clone(),
                    state,
                    turn_deadline_secs: deadline,
                }
            };
            let _ = self
                .broadcast_tx
                .send((BroadcastTarget::AllSpectators, msg));
        }
        self.broadcast_replay_ref_if_over();
    }

    /// After the final action, push lobby state so clients learn the
    /// `last_replay_ref` without waiting for a return to the lobby.
    fn broadcast_replay_ref_if_over(&self) {
        if self.phase == RoomPhase::GameOver && self.last_replay_ref.is_some() {
            self.broadcast_lobby_state();
        }
    }

    pub fn broadcast_timeout_action(&self, player: usize, action: &PlayerAction) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_view(PlayerId(i as u8));
                let _ = self.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::TimeoutAction {
                        player,
                        action: action.clone(),
                        state,
                    },
                ));
            }
        }
        if self.spectators.iter().any(|s| s.connected) {
            let state = game.get_observer_view();
            let _ = self.broadcast_tx.send((
                BroadcastTarget::AllSpectators,
                ServerMessage::TimeoutAction {
                    player,
                    action: action.clone(),
                    state,
                },
            ));
        }
        self.broadcast_replay_ref_if_over();
    }

    // ─── Role changes (Lobby phase) ──────────────────────────────────

    /// Move the human at `from_slot` into `new_slot`. Old slot becomes
    /// Empty; any Bot that occupied `new_slot` is discarded. Updates
    /// `creator` if the caller was the creator. Lobby phase only.
    pub fn take_slot(&mut self, from_slot: usize, new_slot: usize) -> Result<(), String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot change colors during game".to_string());
        }
        if from_slot >= self.num_players || new_slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }
        if from_slot == new_slot {
            return Err("Already in that slot".to_string());
        }
        if !matches!(self.players[from_slot].slot_type, PlayerSlotType::Human) {
            return Err("Only seated humans can change colors".to_string());
        }
        match self.players[new_slot].slot_type {
            PlayerSlotType::Empty | PlayerSlotType::Bot { .. } => {}
            PlayerSlotType::Human => {
                return Err("Target color is taken by another player".to_string());
            }
        }
        let moving = std::mem::replace(&mut self.players[from_slot], PlayerSlot::empty());
        self.players[new_slot] = moving;
        if self.creator == from_slot {
            self.creator = new_slot;
        }
        self.touch();
        Ok(())
    }

    /// Human at `from_slot` leaves the seat and joins the spectators list.
    /// Their slot becomes Empty. If they were the creator, pick a new one
    /// (falls back to the old seat staying creator-less until someone
    /// joins, matching the existing auto_promote_host semantics).
    pub fn become_spectator(&mut self, from_slot: usize) -> Result<String, String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot become spectator during game".to_string());
        }
        if from_slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }
        if !matches!(self.players[from_slot].slot_type, PlayerSlotType::Human) {
            return Err("Only seated humans can become spectators".to_string());
        }
        let old = std::mem::replace(&mut self.players[from_slot], PlayerSlot::empty());
        let token = old
            .session_token
            .clone()
            .ok_or_else(|| "Seated player has no session".to_string())?;
        let was_connected = old.connected;
        self.spectators.push(Spectator {
            name: old.name,
            session_token: token.clone(),
            connected: was_connected,
            disconnected_at: None,
            account: old.account,
        });
        if self.creator == from_slot {
            // Try to hand off to another still-connected human; if none,
            // the old creator stays as the nominal creator until a rejoin
            // — the ws handler's auto_promote_host will pick up from here.
            self.auto_promote_host();
        }
        self.touch();
        Ok(token.to_string())
    }

    /// Spectator at `spectator_idx` takes `new_slot` (must be Empty/Bot).
    /// They are removed from the spectators list. Lobby phase only.
    /// Returns the new player slot index.
    pub fn spectator_take_slot(
        &mut self,
        spectator_idx: usize,
        new_slot: usize,
    ) -> Result<usize, String> {
        if self.phase != RoomPhase::Lobby {
            return Err("Cannot take a color during game".to_string());
        }
        if spectator_idx >= self.spectators.len() {
            return Err("Invalid spectator".to_string());
        }
        if new_slot >= self.num_players {
            return Err("Invalid slot".to_string());
        }
        match self.players[new_slot].slot_type {
            PlayerSlotType::Empty | PlayerSlotType::Bot { .. } => {}
            PlayerSlotType::Human => {
                return Err("Color is taken by another player".to_string());
            }
        }
        let spec = self.spectators.remove(spectator_idx);
        self.players[new_slot] = PlayerSlot {
            name: spec.name,
            slot_type: PlayerSlotType::Human,
            session_token: Some(spec.session_token),
            connected: spec.connected,
            disconnected_at: spec.disconnected_at,
            account: spec.account,
            connection: 0,
        };
        self.name_bots();
        self.touch();
        Ok(new_slot)
    }

    /// Append a spectator; returns their index in `self.spectators`.
    pub fn add_spectator(&mut self, name: String, token: SessionToken) -> usize {
        self.add_spectator_with(name, token, None)
    }

    pub fn add_spectator_with(
        &mut self,
        name: String,
        token: SessionToken,
        account: Option<SlotAccount>,
    ) -> usize {
        self.spectators.push(Spectator {
            name,
            session_token: token,
            connected: false,
            disconnected_at: None,
            account,
        });
        self.touch();
        self.spectators.len() - 1
    }

    /// Find the current vector index of a spectator by session token.
    /// Returns None if the spectator has been reaped.
    pub fn find_spectator(&self, token: &str) -> Option<usize> {
        self.spectators
            .iter()
            .position(|s| s.session_token.as_str() == token)
    }
}
