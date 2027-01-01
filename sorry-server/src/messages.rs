use serde::{Deserialize, Serialize};
use sorry_core::{PlayerAction, PlayerView};

/// Client → server WebSocket messages. Tagged by `"type"` and reject unknown
/// fields so protocol drift surfaces loudly in development.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum ClientMessage {
    ConfigureSlot {
        slot: usize,
        player_type: String,
    },
    SetNumPlayers {
        num_players: usize,
    },
    SetRules {
        rules: String,
    },
    KickPlayer {
        slot: usize,
    },
    PromoteHost {
        slot: usize,
    },
    SetTurnTimer {
        secs: Option<u64>,
    },
    StartGame,
    Action {
        action: PlayerAction,
    },
    PlayAgain,
    ReturnToLobby,
    /// Seated player or spectator takes an Empty/Bot slot. For seated
    /// players, their old slot becomes Empty; for spectators, they leave
    /// the spectator list. Lobby phase only.
    TakeSlot {
        slot: usize,
    },
    /// Seated player drops to the spectator list; their slot becomes
    /// Empty. Lobby phase only.
    BecomeSpectator,
    /// Accounts Hello (§8.3). Consumed as the first frame on account-bound
    /// seats; ignored anywhere else.
    Hello {
        token: String,
    },
    Ping,
}

/// Server → client WebSocket messages.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum ServerMessage {
    RoomState {
        state: RoomLobbyState,
    },
    GameState {
        state: PlayerView,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_deadline_secs: Option<u64>,
    },
    ActionApplied {
        player: usize,
        action: PlayerAction,
        state: PlayerView,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_deadline_secs: Option<u64>,
    },
    BotAction {
        player: usize,
        action: PlayerAction,
        state: PlayerView,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_deadline_secs: Option<u64>,
    },
    TimeoutAction {
        player: usize,
        action: PlayerAction,
        state: PlayerView,
    },
    PlayerJoined {
        player_index: usize,
        name: String,
    },
    PlayerLeft {
        player_index: usize,
    },
    PlayerReconnected {
        player_index: usize,
    },
    Kicked {
        reason: String,
    },
    Error {
        code: String,
        message: String,
    },
    /// The server is quiesced for a deploy; nothing was committed. Resend
    /// the same message after `retry_after_ms`.
    Paused {
        retry_after_ms: u64,
    },
    /// Which seat this connection holds. Sent on connect and after a seat
    /// change, so the client never infers its seat (or host status) itself.
    YourSeat {
        player_index: usize,
    },
    Pong,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind")]
pub enum PlayerSlotType {
    Human,
    Bot { strategy: String },
    Empty,
}

#[derive(Debug, Clone, Serialize)]
pub struct LobbyPlayer {
    pub slot: usize,
    pub name: String,
    pub player_type: PlayerSlotType,
    /// A bot is finishing this game for the person named here, who left.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken_over: bool,
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disconnect_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LobbySpectator {
    pub idx: usize,
    pub name: String,
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disconnect_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoomLobbyState {
    pub room_code: String,
    pub phase: String,
    pub players: Vec<LobbyPlayer>,
    pub spectators: Vec<LobbySpectator>,
    pub num_players: usize,
    pub rules: String,
    pub creator: usize,
    pub available_strategies: Vec<String>,
    pub available_rules: Vec<String>,
    pub idle_timeout_secs: Option<u64>,
    pub turn_timer_secs: Option<u64>,
    pub last_winners: Vec<usize>,
    /// Ledger key of the last finished game; fetch its replay bundle from
    /// `GET /api/replays/{ref}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_replay_ref: Option<String>,
    /// Seats that can open that replay, when only the accounts that played may.
    /// Absent when anyone with the ref can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_replay_seats: Option<Vec<usize>>,
    /// How the current/last game reports to accounts: "rated" or "casual".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<crate::store::LedgerMode>,
    /// Matchmaking room (§10.2): "waiting" for reserved players, then
    /// "starting" while accounts confirms the open. Absent for normal rooms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
}

// REST DTOs

#[derive(Debug, Deserialize)]
pub struct CreateRoomRequest {
    pub player_name: String,
    pub num_players: usize,
    pub rules: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CreateRoomResponse {
    pub room_code: String,
    pub session_token: String,
    pub player_index: usize,
}

#[derive(Debug, Deserialize)]
pub struct JoinRoomRequest {
    pub player_name: String,
}

#[derive(Debug, Serialize)]
pub struct JoinRoomResponse {
    pub session_token: String,
    pub player_index: usize,
}

#[derive(Debug, Deserialize)]
pub struct PartyJoinRequest {
    pub player_name: String,
    /// Session this browser already got from the link, to return to its seat.
    #[serde(default)]
    pub session_token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PartyJoinResponse {
    pub room_code: String,
    pub created: bool,
    pub session_token: String,
    pub player_index: usize,
}

#[derive(Debug, Serialize)]
pub struct RoomInfoResponse {
    pub room_code: String,
    pub num_players: usize,
    pub rules: String,
    pub players_joined: usize,
    pub phase: String,
}

#[derive(Debug, Deserialize)]
pub struct SpectateRoomRequest {
    pub player_name: String,
}

#[derive(Debug, Serialize)]
pub struct SpectateRoomResponse {
    pub session_token: String,
    pub spectator_index: usize,
}

#[derive(Debug, Serialize)]
pub struct MetaResponse {
    pub available_rules: Vec<String>,
    pub available_strategies: Vec<String>,
    /// Present only when accounts are enabled; the browser signs in at
    /// `public_url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accounts: Option<AccountsMeta>,
}

#[derive(Debug, Serialize)]
pub struct AccountsMeta {
    pub public_url: String,
    /// Pool rated games report to.
    pub rated_pool: String,
    /// Matchmaking pool for unrated games.
    pub casual_pool: String,
    /// Variant and rules revision a matchmaking request must name.
    pub variant: String,
    pub rules_version: String,
}

/// A room where the signed-in account holds a seat (`GET /api/me/rooms`).
#[derive(Debug, Serialize)]
pub struct MyRoom {
    pub room_code: String,
    pub phase: String,
    pub player_index: usize,
    pub session_token: String,
}
