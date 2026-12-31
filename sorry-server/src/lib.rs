//! `sorry-server` — axum + WebSocket multiplayer host for the Sorry! engine.
//!
//! The binary in `main.rs` is a thin bootstrap; everything testable lives
//! here so integration tests can import and spin up a server in-process.

pub mod accounts;
pub mod admin;
pub mod compat;
pub mod history;
pub mod lobby;
pub mod local_history;
pub mod messages;
pub mod names;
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
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{Json, Response};
use axum::routing::{get, post};
use game_accounts::auth::AuthError;
use serde::Deserialize;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;

use lobby::{Lobby, SessionRef};
use messages::{
    AccountsMeta, CreateRoomRequest, CreateRoomResponse, JoinRoomRequest, JoinRoomResponse,
    MetaResponse, MyRoom, PartyJoinRequest, PartyJoinResponse, PlayerSlotType, RoomInfoResponse,
    SpectateRoomRequest, SpectateRoomResponse,
};

pub struct AppStateInner {
    pub lobby: Lobby,
    /// Flipped to `true` on SIGTERM/Ctrl-C; open sockets close with 1012.
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// `POST /api/history/local` per-account limiter.
    pub local_history_limit: local_history::RateLimiter,
}

impl AppStateInner {
    pub fn new(lobby: Lobby) -> Self {
        Self {
            lobby,
            shutdown: tokio::sync::watch::channel(false).0,
            local_history_limit: local_history::RateLimiter::default(),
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
        .route("/party/{party_id}", get(party_info).post(join_party))
        .route("/replays/{local_ref}", get(replay_bundle))
        .route(
            "/history/local",
            post(submit_local_game).layer(DefaultBodyLimit::max(local_history::MAX_BODY_BYTES)),
        )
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

/// The signed-in player from `Authorization: Bearer`, or `None` for someone
/// playing by name: only a missing header means that, and anything in it that
/// isn't a good token is a 401, or a 503 while tokens can't be checked.
/// Without accounts the header is ignored.
fn request_player(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<game_accounts::auth::Player>, (StatusCode, String)> {
    let Some(accounts) = &state.lobby.accounts else {
        return Ok(None);
    };
    let Some(header) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    accounts::bearer(header.to_str().ok())
        .ok_or(AuthError::InvalidToken)
        .and_then(|token| accounts.verify(token))
        .map(Some)
        .map_err(|e| match e {
            AuthError::NeedsSnapshot => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Accounts is reconnecting. Try again in a moment.".to_string(),
            ),
            e => (StatusCode::UNAUTHORIZED, e.to_string()),
        })
}

/// 503 while new rooms are refused for a deploy, 400 for everything else.
fn lobby_error(e: String) -> (StatusCode, String) {
    if e == lobby::UPDATING {
        (StatusCode::SERVICE_UNAVAILABLE, e)
    } else {
        (StatusCode::BAD_REQUEST, e)
    }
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
        .map_err(lobby_error)?;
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

/// Open a party link: the first caller gets a new room, later ones join it.
async fn join_party(
    State(state): State<AppState>,
    Path(party_id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(req): Json<PartyJoinRequest>,
) -> Result<Json<PartyJoinResponse>, (StatusCode, String)> {
    let player = request_player(&state, &headers)?;
    let seat = state
        .lobby
        .join_party(
            party_id,
            req.player_name,
            req.session_token.as_deref(),
            player.as_ref(),
        )
        .await
        .map_err(lobby_error)?;
    Ok(Json(PartyJoinResponse {
        room_code: seat.code,
        created: seat.created,
        session_token: seat.token.to_string(),
        player_index: seat.player_index,
    }))
}

/// The party's room, so someone who can't be seated can watch it.
async fn party_info(
    State(state): State<AppState>,
    Path(party_id): Path<uuid::Uuid>,
) -> Result<Json<RoomInfoResponse>, (StatusCode, String)> {
    let code = state
        .lobby
        .parties
        .get(&party_id)
        .map(|code| code.clone())
        .ok_or((StatusCode::NOT_FOUND, "Room not found".to_string()))?;
    room_info(State(state), Path(code)).await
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

/// `POST /api/history/local`: verify, store and report a finished
/// browser-played game (see `local_history`).
async fn submit_local_game(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    use local_history::{Rejection, StoreOutcome};
    use serde_json::json;
    let err = |code: StatusCode, e: &str| (code, Json(json!({ "error": e })));
    let Some(accounts) = state.lobby.accounts.clone() else {
        return Err(err(StatusCode::NOT_FOUND, "accounts_disabled"));
    };
    let token = accounts::bearer(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
    )
    .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    let player = accounts
        .verify(token)
        .map_err(|_| err(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    if player.guest {
        return Ok(Json(json!({ "status": "ignored" })));
    }
    let received = game_accounts::client::unix_now();
    if !state.local_history_limit.allow(player.id, received) {
        return Err(err(StatusCode::TOO_MANY_REQUESTS, "rate_limited"));
    }
    let invalid = || err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_record");
    let sub: local_history::LocalSubmission =
        serde_json::from_slice(&body).map_err(|_| invalid())?;
    let local_ref = local_history::local_ref(player.id, sub.client_game_id);
    let sha = local_history::body_sha256(&body);
    let store = state.lobby.store.clone();
    let ok = |status: &str| {
        Json(json!({
            "status": status,
            "local_ref": local_ref,
            "replay_url": format!("/replay/{local_ref}"),
        }))
    };
    let conflict = || err(StatusCode::CONFLICT, "conflict");
    let internal = |e: String| {
        tracing::error!(%local_ref, "local game submission failed: {e}");
        err(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    };
    let outcome = tokio::task::spawn_blocking(move || {
        match store.local_submission(&local_ref.to_string()) {
            Ok(Some(h)) if h == sha => return Ok(Ok(StoreOutcome::Duplicate)),
            Ok(Some(_)) => return Ok(Ok(StoreOutcome::Conflict)),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        let verified =
            match local_history::verify(&sub, &player, Some(&accounts), local_ref, received) {
                Ok(v) => v,
                Err(r) => return Ok(Err(r)),
            };
        local_history::store(&store, &verified, player.id, &sha)
            .map(Ok)
            .map_err(|e| {
                if store::is_paused_error(&e) {
                    "paused".to_string()
                } else {
                    e.to_string()
                }
            })
    })
    .await
    .map_err(|e| internal(e.to_string()))?;
    match outcome {
        Ok(Ok(StoreOutcome::Stored)) => Ok(ok("stored")),
        Ok(Ok(StoreOutcome::Duplicate)) => Ok(ok("duplicate")),
        Ok(Ok(StoreOutcome::Conflict)) => Err(conflict()),
        Ok(Err(Rejection::UnsupportedRules)) => {
            Err(err(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_rules"))
        }
        Ok(Err(Rejection::InvalidRecord(why))) => {
            tracing::info!(%local_ref, "rejected local game: {why}");
            Err(invalid())
        }
        Err(e) if e == "paused" => Err(err(StatusCode::SERVICE_UNAVAILABLE, "updating")),
        Err(e) => Err(internal(e)),
    }
}
