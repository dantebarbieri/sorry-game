//! `sorry-server` — axum + WebSocket multiplayer host for the Sorry! engine.
//!
//! The binary in `main.rs` is a thin bootstrap; everything testable lives
//! here so integration tests can import and spin up a server in-process.

pub mod accounts;
pub mod admin;
pub mod blocking;
pub mod compat;
pub mod history;
pub mod limits;
pub mod lobby;
pub mod local_history;
pub mod messages;
pub mod names;
pub mod queue;
pub mod resume;
pub mod room;
pub mod session;
pub mod shared;
pub mod store;
pub mod strategies;
pub mod ws;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use game_accounts::auth::AuthError;
use game_accounts::share::{ReplayShare, SHARED_HEADERS, ShareList, ShareState};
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
    /// Replay links changed, and shared replays opened, per client address.
    pub share_limit: limits::IpLimiter,
    pub shared_view_limit: limits::IpLimiter,
}

impl AppStateInner {
    pub fn new(lobby: Lobby) -> Self {
        Self {
            lobby,
            shutdown: tokio::sync::watch::channel(false).0,
            local_history_limit: local_history::RateLimiter::default(),
            share_limit: limits::IpLimiter::new(limits::MAX_SHARES),
            shared_view_limit: limits::IpLimiter::new(limits::MAX_SHARED_VIEWS),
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
            "/replays/{local_ref}/share",
            get(share_state).post(start_sharing).delete(stop_sharing),
        )
        .route("/shares", get(my_shares))
        .route("/shared/{token}", get(shared_replay))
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

type Refusal = (StatusCode, String);

/// A finished game as it is stored.
struct FinishedGame {
    bundle: Vec<u8>,
    seats: Vec<store::SeatRecord>,
    config: store::GameConfig,
}

fn no_replay() -> Refusal {
    (StatusCode::NOT_FOUND, "Replay not found".to_string())
}

fn lookup_failed() -> Refusal {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Replay lookup failed".to_string(),
    )
}

/// 404 while the game is still live or if the ref is unknown.
async fn finished_game(state: &AppState, local_ref: &str) -> Result<FinishedGame, Refusal> {
    let store = state.lobby.store.clone();
    let lookup_ref = local_ref.to_string();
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
        lookup_failed()
    })?;
    let bundle = bundle.ok_or_else(no_replay)?;
    // Fail closed: without the seat record we can't tell who may view it.
    let Some((seats, config)) = seats else {
        tracing::warn!(%local_ref, "replay bundle without a game record; refusing");
        return Err(no_replay());
    };
    Ok(FinishedGame {
        bundle,
        seats,
        config,
    })
}

/// Replay bundle (§8.6) for a finished game. When any human seat had an
/// account, the request must carry `Authorization: Bearer <game token>` for one
/// of those accounts; anyone else gets the same 404 as for a game that doesn't
/// exist, so the replay's existence is not revealed. All-anonymous games stay
/// open (the ref is the capability).
async fn replay_bundle(
    State(state): State<AppState>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Refusal> {
    let game = finished_game(&state, &local_ref).await?;
    let viewers = history::replay_viewers(&game.seats, &game.config);
    if !viewers.is_empty() {
        let player = request_player(&state, &headers)
            .ok()
            .flatten()
            .ok_or_else(no_replay)?;
        if !viewers.contains(&player.id) {
            return Err(no_replay());
        }
    }
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, "Authorization")
        .body(axum::body::Body::from(game.bundle))
        .expect("static response parts"))
}

/// The accounts client and the signed-in player asking about replay links.
/// `denied` answers everyone else, except that it's a 503 while tokens can't
/// be checked. 404 without accounts.
fn sharing_player(
    state: &AppState,
    headers: &HeaderMap,
    denied: fn() -> Refusal,
) -> Result<(Arc<accounts::Accounts>, uuid::Uuid), Refusal> {
    let accounts = state.lobby.accounts.clone().ok_or_else(no_replay)?;
    let header = headers.get(header::AUTHORIZATION);
    let token = accounts::bearer(header.and_then(|h| h.to_str().ok())).ok_or_else(denied)?;
    match accounts.verify(token) {
        Ok(player) => Ok((accounts, player.id)),
        Err(AuthError::NeedsSnapshot | AuthError::UnknownKey) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Accounts is reconnecting. Try again in a moment.".to_string(),
        )),
        Err(_) => Err(denied()),
    }
}

/// Someone who played in a finished game with an account, and may share it.
struct Participant {
    accounts: Arc<accounts::Accounts>,
    game: FinishedGame,
    local_ref: uuid::Uuid,
    account: uuid::Uuid,
}

/// Everyone else gets the 404 of a game that does not exist.
async fn participant(
    state: &AppState,
    local_ref: &str,
    headers: &HeaderMap,
) -> Result<Participant, Refusal> {
    let (accounts, account) = sharing_player(state, headers, no_replay)?;
    let id: uuid::Uuid = local_ref.parse().map_err(|_| no_replay())?;
    let game = finished_game(state, &id.to_string()).await?;
    if !history::replay_viewers(&game.seats, &game.config).contains(&account) {
        return Err(no_replay());
    }
    Ok(Participant {
        accounts,
        game,
        local_ref: id,
        account,
    })
}

const PRIVATE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "private, no-store")];

/// The share endpoints' answer, errors included, which no cache may keep.
fn share_answer(answer: Result<Option<ReplayShare>, Refusal>) -> Response {
    (PRIVATE, answer.map(|share| Json(ShareState::from(share)))).into_response()
}

fn share_failed(e: game_accounts::RecordError) -> Refusal {
    tracing::error!("replay link failed: {e}");
    lookup_failed()
}

fn check_limit(
    limit: &limits::IpLimiter,
    headers: &HeaderMap,
    peer: SocketAddr,
) -> Result<(), Refusal> {
    if limit.allow(limits::client_ip(headers, peer)) {
        return Ok(());
    }
    Err((
        StatusCode::TOO_MANY_REQUESTS,
        "Too many tries. Please wait a few minutes.".to_string(),
    ))
}

/// The public copy, or `None` if this version cannot make one.
async fn public_copy(
    game: FinishedGame,
    sharer: uuid::Uuid,
) -> Result<Option<shared::PublicReplay>, Refusal> {
    tokio::task::spawn_blocking(move || {
        shared::build(&game.bundle, &game.seats, &game.config, sharer)
    })
    .await
    .map_err(|_| lookup_failed())
}

async fn share_state(
    State(state): State<AppState>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Response {
    let find = async {
        let p = participant(&state, &local_ref, &headers).await?;
        let store = p.accounts.client.store();
        let share = store.replay_share(p.local_ref, p.account).await;
        let share = share.map_err(share_failed)?;
        // A link that is on can always be turned off.
        if share.is_none() && public_copy(p.game, p.account).await?.is_none() {
            return Err(no_replay());
        }
        Ok(share)
    };
    share_answer(find.await)
}

async fn start_sharing(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Response {
    let start = async {
        check_limit(&state.share_limit, &headers, peer)?;
        let p = participant(&state, &local_ref, &headers).await?;
        if public_copy(p.game, p.account).await?.is_none() {
            return Err(no_replay());
        }
        let store = p.accounts.client.store();
        let now = game_accounts::client::unix_now();
        let share = store.share_replay(p.local_ref, p.account, now).await;
        share.map(Some).map_err(share_failed)
    };
    share_answer(start.await)
}

async fn stop_sharing(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Response {
    let stop = async {
        check_limit(&state.share_limit, &headers, peer)?;
        let p = participant(&state, &local_ref, &headers).await?;
        let store = p.accounts.client.store();
        let stopped = store.stop_sharing_replay(p.local_ref, p.account).await;
        stopped.map(|()| None).map_err(share_failed)
    };
    share_answer(stop.await)
}

/// The caller's active links in this game, for the shared history page.
async fn my_shares(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let list = async {
        let denied = || (StatusCode::UNAUTHORIZED, "Sign in required".to_string());
        let (accounts, account) = sharing_player(&state, &headers, denied)?;
        let shares = accounts.client.store().replay_shares(account).await;
        Ok::<_, Refusal>(Json(ShareList::from(shares.map_err(share_failed)?)))
    };
    (PRIVATE, list.await).into_response()
}

/// A replay someone made public. The contract is `docs/replay-links.md` in
/// game-accounts.
async fn shared_replay(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    let find = async {
        check_limit(&state.shared_view_limit, &headers, peer)?;
        find_shared(&state, &token).await
    };
    (SHARED_HEADERS, find.await).into_response()
}

async fn find_shared(state: &AppState, token: &str) -> Result<Json<shared::PublicReplay>, Refusal> {
    let stopped = || {
        (
            StatusCode::NOT_FOUND,
            "This replay is not shared".to_string(),
        )
    };
    let accounts = state.lobby.accounts.as_ref().ok_or_else(stopped)?;
    let share = accounts.client.shared_replay(token).await;
    let share = share.map_err(share_failed)?.ok_or_else(stopped)?;
    let game = finished_game(state, &share.local_ref.to_string())
        .await
        .map_err(|e| {
            if e.0 == StatusCode::NOT_FOUND {
                stopped()
            } else {
                e
            }
        })?;
    let copy = public_copy(game, share.account_id).await?;
    copy.map(Json).ok_or_else(|| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "This replay was recorded by another version of the game".to_string(),
        )
    })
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
