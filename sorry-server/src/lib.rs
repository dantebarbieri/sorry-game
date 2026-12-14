//! `sorry-server` — axum + WebSocket multiplayer host for the Sorry! engine.
//!
//! The binary in `main.rs` is a thin bootstrap; everything testable lives
//! here so integration tests can import and spin up a server in-process.

pub mod accounts;
pub mod admin;
pub mod compat;
pub mod history;
pub mod lobby;
pub mod messages;
pub mod queue;
pub mod resume;
pub mod room;
pub mod session;
pub mod store;
pub mod strategies;
pub mod ws;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{Json, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;

use lobby::{Lobby, SessionRef};
use messages::{
    AccountsMeta, CreateRoomRequest, CreateRoomResponse, JoinRoomRequest, JoinRoomResponse,
    MetaResponse, MyRoom, PlayerSlotType, RoomInfoResponse, SpectateRoomRequest,
    SpectateRoomResponse,
};

pub struct AppStateInner {
    pub lobby: Lobby,
    /// Flipped to `true` on SIGTERM/Ctrl-C; open sockets close with 1012.
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

impl AppStateInner {
    pub fn new(lobby: Lobby) -> Self {
        Self {
            lobby,
            shutdown: tokio::sync::watch::channel(false).0,
        }
    }
}

pub type AppState = Arc<AppStateInner>;

pub fn build_app(state: AppState, cors_origin: Option<HeaderValue>) -> Router {
    let api_routes: Router<AppState> = Router::new()
        .route("/rooms", post(create_room))
        .route("/rooms/{code}", get(room_info))
        .route("/rooms/{code}/join", post(join_room))
        .route("/rooms/{code}/spectate", post(spectate_room))
        .route("/rooms/{code}/ws", get(ws_upgrade))
        .route("/replays/{local_ref}", get(replay_bundle))
        .route("/me/rooms", get(my_rooms))
        .route("/meta", get(meta));

    let mut app = Router::new()
        .nest("/api", api_routes)
        .layer(CompressionLayer::new());

    if let Some(origin) = cors_origin {
        let cors = CorsLayer::new()
            .allow_origin(origin)
            .allow_methods([Method::GET, Method::POST])
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION]);
        app = app.layer(cors);
    }

    app.with_state(state)
}

/// The signed-in player from `Authorization: Bearer`. Always `None`
/// without accounts (the header is ignored); 401 for a bad token.
fn request_player(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<game_accounts::auth::Player>, (StatusCode, String)> {
    let Some(accounts) = &state.lobby.accounts else {
        return Ok(None);
    };
    let header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let Some(token) = accounts::bearer(header) else {
        return Ok(None);
    };
    accounts
        .verify(token)
        .map(Some)
        .map_err(|e| (StatusCode::UNAUTHORIZED, e.to_string()))
}

async fn create_room(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRoomRequest>,
) -> Result<Json<CreateRoomResponse>, (StatusCode, String)> {
    let player = request_player(&state, &headers)?;
    let (code, token, player_index) = state
        .lobby
        .create_room(req.player_name, req.num_players, req.rules, player.as_ref())
        .map_err(|e| {
            if e == lobby::UPDATING {
                (StatusCode::SERVICE_UNAVAILABLE, e)
            } else {
                (StatusCode::BAD_REQUEST, e)
            }
        })?;
    Ok(Json(CreateRoomResponse {
        room_code: code,
        session_token: token.to_string(),
        player_index,
    }))
}

async fn room_info(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Json<RoomInfoResponse>, (StatusCode, String)> {
    let room_ref = state
        .lobby
        .get_room(&code)
        .ok_or((StatusCode::NOT_FOUND, "Room not found".to_string()))?;
    let room = room_ref.lock().await;
    let players_joined = room
        .players
        .iter()
        .filter(|p| p.slot_type != PlayerSlotType::Empty)
        .count();
    Ok(Json(RoomInfoResponse {
        room_code: room.code.clone(),
        num_players: room.num_players,
        rules: room.rules_name.clone(),
        players_joined,
        phase: room.phase_label().to_string(),
    }))
}

async fn join_room(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    Json(req): Json<JoinRoomRequest>,
) -> Result<Json<JoinRoomResponse>, (StatusCode, String)> {
    let player = request_player(&state, &headers)?;
    let (token, player_index) = state
        .lobby
        .join_room(&code, req.player_name, player.as_ref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(JoinRoomResponse {
        session_token: token.to_string(),
        player_index,
    }))
}

async fn spectate_room(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SpectateRoomRequest>,
) -> Result<Json<SpectateRoomResponse>, (StatusCode, String)> {
    let player = request_player(&state, &headers)?;
    let (token, spectator_index) = state
        .lobby
        .spectate_room(&code, req.player_name, player.as_ref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(SpectateRoomResponse {
        session_token: token.to_string(),
        spectator_index,
    }))
}

#[derive(Deserialize)]
struct WsQuery {
    token: String,
}

async fn ws_upgrade(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(query): Query<WsQuery>,
    ConnectInfo(_addr): ConnectInfo<SocketAddr>,
    ws: WebSocketUpgrade,
) -> Result<Response, (StatusCode, String)> {
    let session = state.lobby.get_session(&query.token).ok_or((
        StatusCode::UNAUTHORIZED,
        "Invalid session token".to_string(),
    ))?;

    if session.code() != code {
        return Err((
            StatusCode::FORBIDDEN,
            "Token does not match this room".to_string(),
        ));
    }

    let room = state
        .lobby
        .get_room(&code)
        .ok_or((StatusCode::NOT_FOUND, "Room not found".to_string()))?;

    let token = query.token;
    Ok(ws.on_upgrade(move |socket| async move {
        match session {
            SessionRef::Player {
                code: room_code,
                slot,
            } => {
                ws::handle_player_ws(socket, state, room, room_code, slot).await;
            }
            SessionRef::Spectator { code: room_code } => {
                ws::handle_spectator_ws(socket, state, room, room_code, token).await;
            }
        }
    }))
}

/// Replay bundle (§8.6) for a finished game. 404 while the game is still
/// live or if the ref is unknown. When any human seat had an account, the
/// request must carry `Authorization: Bearer <game token>` for one of those
/// accounts; anyone else gets the same 404, so the replay's existence is
/// not revealed. All-anonymous games stay open (the ref is the capability).
async fn replay_bundle(
    State(state): State<AppState>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let not_found = || (StatusCode::NOT_FOUND, "Replay not found".to_string());
    let store = state.lobby.store.clone();
    let lookup_ref = local_ref.clone();
    let (bundle, seats) = tokio::task::spawn_blocking(move || {
        let Some(bundle) = store.replay_bundle(&lookup_ref)? else {
            return Ok::<_, rusqlite::Error>((None, None));
        };
        Ok((Some(bundle), store.game_seats(&lookup_ref)?))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| {
        tracing::error!(%local_ref, "replay seat lookup failed: {e}");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Replay lookup failed".to_string(),
        )
    })?;
    let bundle = bundle.ok_or_else(not_found)?;
    // Fail closed: without the seat record we can't tell who may view it.
    let Some((seats, config)) = seats else {
        tracing::warn!(%local_ref, "replay bundle without a game record; refusing");
        return Err(not_found());
    };
    let viewers = history::replay_viewers(&seats, &config);
    if !viewers.is_empty() {
        let player = request_player(&state, &headers)
            .ok()
            .flatten()
            .ok_or_else(not_found)?;
        if !viewers.contains(&player.id) {
            return Err(not_found());
        }
    }
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, "Authorization")
        .body(axum::body::Body::from(bundle))
        .expect("static response parts"))
}

async fn meta(State(state): State<AppState>) -> Json<MetaResponse> {
    Json(MetaResponse {
        available_rules: strategies::available_rules(),
        available_strategies: strategies::available_strategies(),
        accounts: state.lobby.accounts.as_ref().map(|a| AccountsMeta {
            public_url: a.public_url.clone(),
            rated_pool: accounts::RATED_POOL.to_string(),
            casual_pool: accounts::CASUAL_POOL.to_string(),
            variant: accounts::LEDGER_RULES.to_string(),
            rules_version: sorry_core::RULES_REV.to_string(),
        }),
    })
}

/// Rooms where the signed-in account holds a seat, so a player can get back
/// into their game from any device. 404 without accounts.
async fn my_rooms(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<MyRoom>>, (StatusCode, String)> {
    if state.lobby.accounts.is_none() {
        return Err((
            StatusCode::NOT_FOUND,
            "Accounts are not enabled".to_string(),
        ));
    }
    let player = request_player(&state, &headers)?
        .ok_or((StatusCode::UNAUTHORIZED, "Sign in required".to_string()))?;
    let rooms: Vec<_> = state
        .lobby
        .rooms
        .iter()
        .map(|e| e.value().clone())
        .collect();
    let mut out = Vec::new();
    for room in rooms {
        let room = room.lock().await;
        for (i, p) in room.players.iter().enumerate() {
            if p.account.is_some_and(|a| a.id == player.id)
                && let Some(token) = &p.session_token
            {
                out.push(MyRoom {
                    room_code: room.code.clone(),
                    phase: room.phase_label().to_string(),
                    player_index: i,
                    session_token: token.to_string(),
                });
            }
        }
    }
    Ok(Json(out))
}
