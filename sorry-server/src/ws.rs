use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::stream::SplitSink;
use futures::{SinkExt, StreamExt};
use game_accounts::auth::{AuthError, HelloAuth, Player, REVOKED_CLOSE_CODE, TokenVerifier};
use game_accounts::client::unix_now;
use game_accounts::protocol::EventEnvelope;
use tokio::sync::broadcast;

use crate::AppState;
use crate::lobby::SessionRef;
use crate::messages::{ClientMessage, ServerMessage};
use crate::room::{BroadcastTarget, PAUSED, RoomPhase, SharedRoom};
use crate::store::PAUSED_RETRY_MS;

const SPECTATOR_AUTO_KICK_SECS: u64 = 300;
const HOST_AUTO_PROMOTE_SECS: u64 = 10;
const BOT_TURN_DELAY_MS: u64 = 500;
const FORFEIT_POLL: Duration = Duration::from_secs(1);
/// Presence heartbeat; accounts expires presence after 45 s without one.
const PRESENCE_INTERVAL: Duration = Duration::from_secs(20);

/// Best-effort presence for a connected, signed-in seat.
async fn send_presence(room: &SharedRoom, account_id: uuid::Uuid) {
    let (accounts, update) = {
        let g = room.lock().await;
        let Some(accounts) = g.accounts.clone() else {
            return;
        };
        let in_game = g.phase == RoomPhase::InGame;
        let update = game_accounts::protocol::PresenceUpdate {
            account_id,
            state: if in_game { "playing" } else { "in_lobby" }.to_string(),
            room_code: Some(g.code.clone()),
            joinable: g.phase == RoomPhase::Lobby
                && g.queue.is_none()
                && g.next_available_slot().is_some(),
        };
        (accounts, update)
    };
    tokio::spawn(async move {
        if let Err(e) = accounts.client.presence(update).await {
            tracing::debug!("presence not sent: {e}");
        }
    });
}

pub async fn handle_player_ws(
    ws: WebSocket,
    state: AppState,
    room: SharedRoom,
    room_code: String,
    player_index: usize,
) {
    // Mutable because the player may move between slots via `TakeSlot`.
    let mut player_index = player_index;
    let (mut ws_tx, mut ws_rx) = ws.split();

    // Account-bound seats must prove the account with a Hello first frame
    // (§8.3); anonymous seats (and servers without accounts) skip this.
    let bound = {
        let guard = room.lock().await;
        guard.players[player_index]
            .account
            .zip(guard.accounts.clone())
    };
    let mut authed: Option<(Player, broadcast::Receiver<EventEnvelope>)> = None;
    if let Some((seat_account, accounts)) = bound {
        let events = accounts.client.events();
        let first = async {
            loop {
                match ws_rx.next().await {
                    Some(Ok(Message::Text(t))) => return Some(t.to_string()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => return None,
                }
            }
        };
        let result = HelloAuth::new(Instant::now())
            .wait(first, accounts.client.verifier(), unix_now())
            .await;
        match result {
            Ok(player) if player.id == seat_account.id => authed = Some((player, events)),
            Ok(_) => {
                send_close(&mut ws_tx, CLOSE_POLICY, "seat belongs to another account").await;
                return;
            }
            Err(AuthError::Revoked) => {
                send_close(&mut ws_tx, REVOKED_CLOSE_CODE, "session revoked").await;
                return;
            }
            Err(AuthError::NeedsSnapshot | AuthError::UnknownKey) => {
                send_close(&mut ws_tx, CLOSE_TRY_AGAIN, "accounts is reconnecting").await;
                return;
            }
            Err(e) => {
                send_close(&mut ws_tx, CLOSE_POLICY, &e.to_string()).await;
                return;
            }
        }
    }

    let (connection, mut broadcast_rx) = {
        let mut room_guard = room.lock().await;
        let connection = room_guard.open_connection(player_index);
        room_guard.players[player_index].connected = true;
        room_guard.players[player_index].disconnected_at = None;
        room_guard.touch();
        // Everyone in a party may have been away when the host left.
        if room_guard.party_id.is_some()
            && room_guard.phase == RoomPhase::Lobby
            && room_guard.host_away_for(Duration::from_secs(HOST_AUTO_PROMOTE_SECS))
        {
            room_guard.auto_promote_host();
        }

        let initial = match room_guard.phase {
            RoomPhase::Lobby | RoomPhase::GameOver => ServerMessage::RoomState {
                state: room_guard.lobby_state(),
            },
            RoomPhase::InGame => match room_guard.player_view(player_index) {
                Some(state) => ServerMessage::GameState {
                    state,
                    turn_deadline_secs: room_guard.turn_deadline_secs(),
                },
                None => ServerMessage::RoomState {
                    state: room_guard.lobby_state(),
                },
            },
        };
        send_msg(&mut ws_tx, &initial).await;
        // The game state doesn't say who is playing.
        if matches!(initial, ServerMessage::GameState { .. }) {
            let state = room_guard.lobby_state();
            send_msg(&mut ws_tx, &ServerMessage::RoomState { state }).await;
        }
        send_msg(&mut ws_tx, &ServerMessage::YourSeat { player_index }).await;

        for (i, slot) in room_guard.players.iter().enumerate() {
            if i != player_index && slot.connected {
                let _ = room_guard.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::PlayerReconnected { player_index },
                ));
            }
        }
        if room_guard.phase == RoomPhase::Lobby {
            room_guard.broadcast_lobby_state();
        }

        (connection, room_guard.broadcast_tx.subscribe())
    };

    // Tracks whether this socket is now servicing a spectator session
    // (because the client sent BecomeSpectator). When set, the outer loop
    // switches filtering to AllSpectators and stops accepting seated-only
    // messages for the remainder of the connection.
    let mut became_spectator: Option<String> = None;
    let mut shutdown_rx = state.shutdown.subscribe();
    crate::queue::maybe_start(&state, &room).await;
    // Signed-in seats report presence while connected (§10.2); it expires
    // on the accounts side when the heartbeats stop.
    let presence_account = authed.as_ref().map(|(p, _)| p.id);
    let mut presence = tokio::time::interval(PRESENCE_INTERVAL);

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                send_restart_close(&mut ws_tx).await;
                break;
            }
            _ = presence.tick(), if presence_account.is_some() && became_spectator.is_none() => {
                if let Some(account_id) = presence_account {
                    send_presence(&room, account_id).await;
                }
            }
            ev = next_event(&mut authed) => {
                if matches!(ev, Err(broadcast::error::RecvError::Closed)) {
                    // Accounts client gone; stop watching rather than spin.
                    if let Some((player, _)) = authed.take() {
                        tracing::warn!(account = %player.id, "accounts event stream closed");
                    }
                    continue;
                }
                if let Some((player, _)) = &authed
                    && revoked(ev, player, &room).await
                {
                    send_close(&mut ws_tx, REVOKED_CLOSE_CODE, "session revoked").await;
                    break;
                }
            }
            msg = ws_rx.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(spec_token) = &became_spectator {
                            let response = handle_spectator_message(
                                text.as_ref(),
                                &state,
                                &room,
                                spec_token,
                            ).await;
                            if let Some(msg) = response {
                                send_msg(&mut ws_tx, &msg).await;
                            }
                        } else {
                            let outcome = handle_player_message(
                                text.as_ref(),
                                &state,
                                &room,
                                player_index,
                            ).await;
                            match outcome {
                                PlayerOutcome::Nothing => {}
                                PlayerOutcome::Reply(msg) => send_msg(&mut ws_tx, &msg).await,
                                PlayerOutcome::BecameSpectator(tok) => {
                                    became_spectator = Some(tok);
                                }
                                PlayerOutcome::MovedToSlot(new_slot) => {
                                    player_index = new_slot;
                                    send_msg(
                                        &mut ws_tx,
                                        &ServerMessage::YourSeat { player_index },
                                    ).await;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            msg = broadcast_rx.recv() => {
                match msg {
                    Ok((target, server_msg)) => {
                        let match_target = match became_spectator {
                            Some(_) => matches!(target, BroadcastTarget::AllSpectators),
                            None => target == BroadcastTarget::Player(player_index),
                        };
                        if match_target {
                            send_msg(&mut ws_tx, &server_msg).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("Player {player_index} lagged {n} messages");
                        let room_guard = room.lock().await;
                        if became_spectator.is_some() {
                            if let Some(game) = room_guard.game.as_ref() {
                                let state = game.get_observer_view();
                                let turn_deadline_secs = room_guard.turn_deadline_secs();
                                drop(room_guard);
                                send_msg(
                                    &mut ws_tx,
                                    &ServerMessage::GameState { state, turn_deadline_secs },
                                ).await;
                            }
                        } else if let Some(state) = room_guard.player_view(player_index) {
                            let turn_deadline_secs = room_guard.turn_deadline_secs();
                            drop(room_guard);
                            send_msg(
                                &mut ws_tx,
                                &ServerMessage::GameState { state, turn_deadline_secs },
                            ).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    // Disconnect path — branch on whether we're still seated or have
    // swapped to spectator.
    if let Some(spec_token) = &became_spectator {
        let mut room_guard = room.lock().await;
        if let Some(idx) = room_guard.find_spectator(spec_token) {
            room_guard.spectators[idx].connected = false;
            room_guard.spectators[idx].disconnected_at = Some(Instant::now());
        }
        room_guard.touch();
        room_guard.broadcast_lobby_state();
        schedule_spectator_cleanup(state.clone(), room.clone());
    } else {
        let mut room_guard = room.lock().await;
        if room_guard.connection_replaced(player_index, connection) {
            return;
        }
        room_guard.players[player_index].connected = false;
        room_guard.players[player_index].disconnected_at = Some(Instant::now());
        room_guard.touch();

        for (i, slot) in room_guard.players.iter().enumerate() {
            if i != player_index && slot.connected {
                let _ = room_guard.broadcast_tx.send((
                    BroadcastTarget::Player(i),
                    ServerMessage::PlayerLeft { player_index },
                ));
            }
        }
        room_guard.broadcast_party_lobby();
        let seat_grace = room_guard.lobby_seat_grace();

        if player_index == room_guard.creator {
            let room_clone = room.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(HOST_AUTO_PROMOTE_SECS)).await;
                let mut room_guard = room_clone.lock().await;
                if room_guard.auto_promote_host() {
                    room_guard.broadcast_lobby_state();
                }
            });
        }

        let room_clone = room.clone();
        let state_ref = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(seat_grace).await;
            let mut room_guard = room_clone.lock().await;
            let kicked = room_guard.auto_kick_disconnected(seat_grace);
            for (_, token) in &kicked {
                if let Some(t) = token {
                    state_ref.lobby.sessions.remove(t);
                }
            }
            if !kicked.is_empty() {
                room_guard.broadcast_lobby_state();
            }
        });
    }

    tracing::info!("Player {player_index} disconnected from room {room_code}");
}

pub async fn handle_spectator_ws(
    ws: WebSocket,
    state: AppState,
    room: SharedRoom,
    room_code: String,
    token: String,
) {
    let (mut ws_tx, mut ws_rx) = ws.split();

    let mut broadcast_rx = {
        let mut room_guard = room.lock().await;
        let idx = match room_guard.find_spectator(&token) {
            Some(i) => i,
            None => {
                send_msg(
                    &mut ws_tx,
                    &ServerMessage::Error {
                        code: "unknown_spectator".to_string(),
                        message: "Spectator session not found".to_string(),
                    },
                )
                .await;
                return;
            }
        };
        room_guard.spectators[idx].connected = true;
        room_guard.spectators[idx].disconnected_at = None;
        room_guard.touch();

        let initial = match room_guard.phase {
            RoomPhase::Lobby | RoomPhase::GameOver => ServerMessage::RoomState {
                state: room_guard.lobby_state(),
            },
            RoomPhase::InGame => match room_guard.game.as_ref() {
                Some(game) => ServerMessage::GameState {
                    state: game.get_observer_view(),
                    turn_deadline_secs: room_guard.turn_deadline_secs(),
                },
                None => ServerMessage::RoomState {
                    state: room_guard.lobby_state(),
                },
            },
        };
        send_msg(&mut ws_tx, &initial).await;
        // The game state doesn't say who is playing.
        if matches!(initial, ServerMessage::GameState { .. }) {
            let state = room_guard.lobby_state();
            send_msg(&mut ws_tx, &ServerMessage::RoomState { state }).await;
        }

        // Announce to seated players that the spectator list changed.
        room_guard.broadcast_lobby_state();

        room_guard.broadcast_tx.subscribe()
    };
    let mut shutdown_rx = state.shutdown.subscribe();

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                send_restart_close(&mut ws_tx).await;
                break;
            }
            msg = ws_rx.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let response = handle_spectator_message(
                            text.as_ref(),
                            &state,
                            &room,
                            &token,
                        ).await;
                        if let Some(msg) = response {
                            send_msg(&mut ws_tx, &msg).await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            msg = broadcast_rx.recv() => {
                match msg {
                    Ok((target, server_msg)) => {
                        if matches!(target, BroadcastTarget::AllSpectators) {
                            send_msg(&mut ws_tx, &server_msg).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let room_guard = room.lock().await;
                        if let Some(game) = room_guard.game.as_ref() {
                            let state = game.get_observer_view();
                            let turn_deadline_secs = room_guard.turn_deadline_secs();
                            drop(room_guard);
                            send_msg(
                                &mut ws_tx,
                                &ServerMessage::GameState { state, turn_deadline_secs },
                            ).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    {
        let mut room_guard = room.lock().await;
        if let Some(idx) = room_guard.find_spectator(&token) {
            room_guard.spectators[idx].connected = false;
            room_guard.spectators[idx].disconnected_at = Some(Instant::now());
        }
        room_guard.touch();
        room_guard.broadcast_lobby_state();
    }

    schedule_spectator_cleanup(state.clone(), room.clone());

    tracing::info!("Spectator disconnected from room {room_code}");
}

/// Outcome of handling one inbound message from a seated player. Lets the
/// loop swap into spectator-filtering mode when the player drops into the
/// stands.
#[allow(clippy::large_enum_variant)]
enum PlayerOutcome {
    Nothing,
    Reply(ServerMessage),
    BecameSpectator(String),
    MovedToSlot(usize),
}

async fn handle_player_message(
    text: &str,
    state: &AppState,
    room: &SharedRoom,
    player_index: usize,
) -> PlayerOutcome {
    let msg: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            return PlayerOutcome::Reply(ServerMessage::Error {
                code: "invalid_message".to_string(),
                message: format!("Failed to parse message: {e}"),
            });
        }
    };

    if !matches!(
        msg,
        ClientMessage::Ping | ClientMessage::Hello { .. } | ClientMessage::Action { .. }
    ) {
        let mut g = room.lock().await;
        if g.queue.is_some() {
            // After a matched game the room becomes an ordinary one.
            if g.phase == RoomPhase::GameOver
                && matches!(msg, ClientMessage::PlayAgain | ClientMessage::ReturnToLobby)
            {
                g.queue = None;
            } else {
                return PlayerOutcome::Reply(err(
                    "queue_room",
                    "Matchmaking rooms can't be reconfigured".to_string(),
                ));
            }
        }
    }

    match msg {
        ClientMessage::Ping => PlayerOutcome::Reply(ServerMessage::Pong),
        // Only meaningful as the first frame on an account-bound seat.
        ClientMessage::Hello { .. } => PlayerOutcome::Nothing,

        ClientMessage::ConfigureSlot { slot, player_type } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("configure slots"));
            }
            match room_guard.configure_slot(slot, &player_type) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("configure_error", e)),
            }
        }

        ClientMessage::SetRules { rules } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("change rules"));
            }
            match room_guard.set_rules(&rules) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("set_rules_error", e)),
            }
        }

        ClientMessage::SetNumPlayers { num_players } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("change player count"));
            }
            match room_guard.set_num_players(num_players) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("set_players_error", e)),
            }
        }

        ClientMessage::KickPlayer { slot } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("kick players"));
            }
            match room_guard.kick_player(slot) {
                Ok(token) => {
                    if let Some(t) = token {
                        state.lobby.sessions.remove(&t);
                    }
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("kick_error", e)),
            }
        }

        ClientMessage::PromoteHost { slot } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("promote players"));
            }
            match room_guard.promote_host(slot) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("promote_error", e)),
            }
        }

        ClientMessage::SetTurnTimer { secs } => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("change the turn timer"));
            }
            match room_guard.set_turn_timer(secs) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("set_timer_error", e)),
            }
        }

        ClientMessage::StartGame => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("start the game"));
            }
            match room_guard.start_game() {
                Ok(()) => {
                    room_guard.broadcast_game_state();
                    room_guard.broadcast_lobby_state();
                    if room_guard.is_current_player_bot() {
                        drop(room_guard);
                        let room_clone = room.clone();
                        tokio::spawn(async move { run_bot_turns(room_clone).await });
                    } else {
                        drop(room_guard);
                        schedule_turn_timeout(room.clone());
                    }
                    PlayerOutcome::Nothing
                }
                Err(e) if e == PAUSED => PlayerOutcome::Reply(paused_msg()),
                Err(e) => PlayerOutcome::Reply(err("start_error", e)),
            }
        }

        ClientMessage::Action { action } => {
            let mut room_guard = room.lock().await;
            match room_guard.apply_human_action(player_index, action.clone()) {
                Ok(()) => {
                    room_guard.broadcast_action(player_index, &action, false);
                    if room_guard.is_current_player_bot() {
                        drop(room_guard);
                        let room_clone = room.clone();
                        tokio::spawn(async move { run_bot_turns(room_clone).await });
                    } else {
                        drop(room_guard);
                        schedule_turn_timeout(room.clone());
                    }
                    PlayerOutcome::Nothing
                }
                Err(e) if e == PAUSED => PlayerOutcome::Reply(paused_msg()),
                Err(e) => PlayerOutcome::Reply(err("action_error", e)),
            }
        }

        ClientMessage::PlayAgain => {
            let mut room_guard = room.lock().await;
            if player_index != room_guard.creator {
                return PlayerOutcome::Reply(not_creator("restart the game"));
            }
            match room_guard.play_again() {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("play_again_error", e)),
            }
        }

        ClientMessage::ReturnToLobby => {
            let mut room_guard = room.lock().await;
            match room_guard.return_to_lobby() {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::Nothing
                }
                Err(e) => PlayerOutcome::Reply(err("return_error", e)),
            }
        }

        ClientMessage::TakeSlot { slot } => {
            let mut room_guard = room.lock().await;
            match room_guard.take_slot(player_index, slot) {
                Ok(()) => {
                    // Re-point the session token to the new slot.
                    if let Some(tok) = room_guard.players[slot].session_token.clone() {
                        state.lobby.sessions.insert(
                            tok.to_string(),
                            SessionRef::Player {
                                code: room_guard.code.clone(),
                                slot,
                            },
                        );
                    }
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::MovedToSlot(slot)
                }
                Err(e) => PlayerOutcome::Reply(err("take_slot_error", e)),
            }
        }

        ClientMessage::BecomeSpectator => {
            let mut room_guard = room.lock().await;
            match room_guard.become_spectator(player_index) {
                Ok(tok) => {
                    state.lobby.sessions.insert(
                        tok.clone(),
                        SessionRef::Spectator {
                            code: room_guard.code.clone(),
                        },
                    );
                    room_guard.broadcast_lobby_state();
                    PlayerOutcome::BecameSpectator(tok)
                }
                Err(e) => PlayerOutcome::Reply(err("become_spectator_error", e)),
            }
        }
    }
}

async fn handle_spectator_message(
    text: &str,
    state: &AppState,
    room: &SharedRoom,
    token: &str,
) -> Option<ServerMessage> {
    let msg: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            return Some(ServerMessage::Error {
                code: "invalid_message".to_string(),
                message: format!("Failed to parse message: {e}"),
            });
        }
    };

    match msg {
        ClientMessage::Ping => Some(ServerMessage::Pong),
        ClientMessage::Hello { .. } => None,
        ClientMessage::TakeSlot { slot } => {
            let mut room_guard = room.lock().await;
            let spec_idx = match room_guard.find_spectator(token) {
                Some(i) => i,
                None => {
                    return Some(err(
                        "unknown_spectator",
                        "Spectator session not found".to_string(),
                    ));
                }
            };
            if room_guard.queue.is_some() {
                return Some(err(
                    "queue_room",
                    "Matchmaking seats are reserved".to_string(),
                ));
            }
            match room_guard.spectator_take_slot(spec_idx, slot) {
                Ok(new_slot) => {
                    state.lobby.sessions.insert(
                        token.to_string(),
                        SessionRef::Player {
                            code: room_guard.code.clone(),
                            slot: new_slot,
                        },
                    );
                    room_guard.broadcast_lobby_state();
                    Some(ServerMessage::Error {
                        code: "role_changed".to_string(),
                        message: "You've taken a seat. Reconnect to play.".to_string(),
                    })
                }
                Err(e) => Some(err("take_slot_error", e)),
            }
        }
        _ => Some(ServerMessage::Error {
            code: "spectator_only".to_string(),
            message: "Spectators cannot send that message".to_string(),
        }),
    }
}

fn not_creator(action: &str) -> ServerMessage {
    ServerMessage::Error {
        code: "not_creator".to_string(),
        message: format!("Only the room creator can {action}"),
    }
}

fn err(code: &str, message: String) -> ServerMessage {
    ServerMessage::Error {
        code: code.to_string(),
        message,
    }
}

fn paused_msg() -> ServerMessage {
    ServerMessage::Paused {
        retry_after_ms: PAUSED_RETRY_MS,
    }
}

fn schedule_spectator_cleanup(state: AppState, room: SharedRoom) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(SPECTATOR_AUTO_KICK_SECS)).await;
        let mut room_guard = room.lock().await;
        while room_guard.is_paused() {
            drop(room_guard);
            tokio::time::sleep(Duration::from_millis(PAUSED_RETRY_MS)).await;
            room_guard = room.lock().await;
        }
        let expired = room_guard
            .auto_kick_disconnected_spectators(Duration::from_secs(SPECTATOR_AUTO_KICK_SECS));
        for t in &expired {
            state.lobby.sessions.remove(t);
        }
        if !expired.is_empty() {
            room_guard.broadcast_lobby_state();
        }
    });
}

/// Watch the current human player's turn. If they exceed the timer, apply a
/// random action on their behalf and continue the flow (bot turn loop or the
/// next human's timer). The timer freezes while the server is quiesced and
/// resumes with its remaining time; the task exits once the turn moves on.
fn schedule_turn_timeout(room: SharedRoom) {
    tokio::spawn(async move {
        let epoch = {
            let room_guard = room.lock().await;
            if room_guard.turn_timer_secs.is_none() {
                return;
            }
            room_guard.turn_epoch
        };
        loop {
            let wait = {
                let mut room_guard = room.lock().await;
                if room_guard.turn_epoch != epoch {
                    return;
                }
                room_guard.observe_penalty_health();
                if room_guard.is_paused() {
                    Some(Duration::from_millis(PAUSED_RETRY_MS))
                } else if room_guard.forfeit_due().is_some() {
                    None
                } else {
                    let pending = room_guard.forfeit_pending().is_some();
                    // While accounts is unhealthy a disconnected rated
                    // player's turn is autoplayed at the timer (no
                    // penalty), but keep polling so the forfeit grace
                    // restarts in full as soon as health recovers.
                    let watch = room_guard.rated_disconnected_turn().is_some();
                    match room_guard.turn_remaining() {
                        None => return,
                        // A disconnected rated player gets the forfeit
                        // grace instead of an autoplay; poll for it.
                        _ if pending => Some(FORFEIT_POLL),
                        Some(left) if left.is_zero() => None,
                        Some(left) if watch => Some(left.min(FORFEIT_POLL)),
                        // +50ms absorbs scheduler jitter.
                        Some(left) => Some(left + Duration::from_millis(50)),
                    }
                }
            };
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
                continue;
            }

            let mut room_guard = room.lock().await;
            if room_guard.turn_epoch != epoch {
                return;
            }
            match room_guard.forfeit_if_due() {
                Ok(Some(_)) => {
                    room_guard.broadcast_lobby_state();
                    room_guard.broadcast_game_state();
                    drop(room_guard);
                    drive_turn(room.clone()).await;
                    return;
                }
                Ok(None) => {}
                Err(e) if e == PAUSED => continue,
                Err(e) => {
                    tracing::error!("Forfeit failed: {e}");
                    return;
                }
            }
            match room_guard.check_turn_timeout() {
                Ok(Some((player, action))) => {
                    room_guard.broadcast_timeout_action(player, &action);
                    if room_guard.is_current_player_bot() {
                        drop(room_guard);
                        let room_clone = room.clone();
                        tokio::spawn(async move { run_bot_turns(room_clone).await });
                    } else {
                        drop(room_guard);
                        schedule_turn_timeout(room.clone());
                    }
                    return;
                }
                Ok(None) => {}
                Err(e) if e == PAUSED => {}
                Err(e) => {
                    tracing::error!("Turn timeout check failed: {e}");
                    return;
                }
            }
        }
    });
}

/// Drive consecutive bot turns with a short visual delay. Stops on a human
/// turn (scheduling the timer) or on game over. While the server is
/// quiesced, bot moves are refused and retried after the pause.
async fn run_bot_turns(room: SharedRoom) {
    let mut delay = Duration::from_millis(BOT_TURN_DELAY_MS);
    loop {
        tokio::time::sleep(delay).await;
        delay = Duration::from_millis(BOT_TURN_DELAY_MS);
        let mut room_guard = room.lock().await;
        if !room_guard.is_current_player_bot() {
            drop(room_guard);
            schedule_turn_timeout(room.clone());
            break;
        }
        match room_guard.apply_bot_action() {
            Ok((bot_player, action)) => {
                room_guard.broadcast_action(bot_player, &action, true);
            }
            Err(e) if e == PAUSED => {
                delay = Duration::from_millis(PAUSED_RETRY_MS);
            }
            Err(e) => {
                tracing::error!("Bot action failed: {e}");
                break;
            }
        }
    }
}

/// Kick off whatever drives the game forward from its current state: the
/// bot loop on a bot's turn, otherwise the human turn timer.
pub async fn drive_turn(room: SharedRoom) {
    let bot_turn = {
        let guard = room.lock().await;
        if guard.phase != RoomPhase::InGame {
            return;
        }
        guard.is_current_player_bot()
    };
    if bot_turn {
        tokio::spawn(async move { run_bot_turns(room).await });
    } else {
        schedule_turn_timeout(room);
    }
}

/// Policy-violation close for a failed Hello.
const CLOSE_POLICY: u16 = 1008;

/// Next accounts event for an authenticated socket; never resolves for an
/// anonymous one.
async fn next_event(
    authed: &mut Option<(Player, broadcast::Receiver<EventEnvelope>)>,
) -> Result<EventEnvelope, broadcast::error::RecvError> {
    match authed {
        Some((_, rx)) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Whether an accounts event ends this player's session (revoked or
/// suspended). After a lag, re-check the admission state directly.
async fn revoked(
    ev: Result<EventEnvelope, broadcast::error::RecvError>,
    player: &Player,
    room: &SharedRoom,
) -> bool {
    let now = unix_now();
    match ev {
        Ok(env) => TokenVerifier::closes_player(&env.event, player, now),
        Err(broadcast::error::RecvError::Lagged(_)) => {
            let accounts = room.lock().await.accounts.clone();
            accounts.is_some_and(|a| !a.client.verifier().admitted_player_allowed(player, now))
        }
        Err(broadcast::error::RecvError::Closed) => false,
    }
}

async fn send_close(tx: &mut SplitSink<WebSocket, Message>, code: u16, reason: &str) {
    let _ = tx
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.to_string().into(),
        })))
        .await;
}

/// Close code 1013 ("try again later"): the sign-in can't be checked while
/// the connection to accounts is down, which says nothing about the player.
const CLOSE_TRY_AGAIN: u16 = 1013;

/// Close code 1012 ("service restart"): tells clients to reconnect promptly
/// — their game will be waiting once the new process has resumed it.
pub const CLOSE_SERVICE_RESTART: u16 = 1012;

async fn send_restart_close(tx: &mut SplitSink<WebSocket, Message>) {
    let _ = tx
        .send(Message::Close(Some(CloseFrame {
            code: CLOSE_SERVICE_RESTART,
            reason: "server restarting".into(),
        })))
        .await;
}

async fn send_msg(tx: &mut SplitSink<WebSocket, Message>, msg: &ServerMessage) {
    if let Ok(json) = serde_json::to_string(msg) {
        let _ = tx.send(Message::Text(json.into())).await;
    }
}
