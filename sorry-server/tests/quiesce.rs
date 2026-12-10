//! Deploy quiesce barrier (accounts design §8.5, R7-2) — design test 11.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sorry_core::RandomStrategy;
use sorry_server::lobby::{Lobby, UPDATING};
use sorry_server::room::{PAUSED, RoomPhase, SharedRoom};
use sorry_server::{AppState, AppStateInner, admin, build_app, ws};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message;

fn new_state() -> AppState {
    Arc::new(AppStateInner::new(Lobby::new(10)))
}

/// Alice (human, slot 0) vs two bots on Play Out. Returns (code, token).
async fn start_game(lobby: &Lobby, turn_timer: Option<u64>) -> (String, String) {
    let (code, token, _) = lobby
        .create_room("Alice".into(), 3, Some("PlayOut".into()), None)
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let mut g = room.lock().await;
    g.configure_slot(1, "Bot:Greedy").unwrap();
    g.configure_slot(2, "Bot:Sidekick").unwrap();
    g.set_turn_timer(turn_timer).unwrap();
    g.start_game().unwrap();
    (code, token.to_string())
}

/// Advance (bots via strategy, Alice via Random) until it is `want_bot`'s
/// kind of turn and at least `min_actions` have been played.
async fn advance_until(room: &SharedRoom, want_bot: bool, min_actions: usize) {
    for _ in 0..10_000 {
        let mut g = room.lock().await;
        assert_eq!(g.phase, RoomPhase::InGame, "game ended early");
        if g.action_log.len() >= min_actions && g.is_current_player_bot() == want_bot {
            g.reset_turn_start();
            return;
        }
        if g.is_current_player_bot() {
            g.apply_bot_action().unwrap();
        } else {
            let idx = g.current_player_index().unwrap();
            let a = human_action(&g);
            g.apply_human_action(idx, a).unwrap();
        }
    }
    panic!("never reached the wanted turn");
}

fn human_action(g: &sorry_server::room::Room) -> sorry_core::PlayerAction {
    g.game
        .as_ref()
        .unwrap()
        .get_bot_action(&RandomStrategy)
        .unwrap()
}

async fn serve(state: AppState) -> SocketAddr {
    let app = build_app(state, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    addr
}

async fn recv_until(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    ty: &str,
) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for message")
            .unwrap()
            .unwrap();
        if let Message::Text(t) = msg {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] == ty {
                return v;
            }
        }
    }
}

/// 11(a) + (c): while quiesced, room creation and every action (human over
/// WebSocket, bot) are refused with nothing committed; after release (e.g.
/// the deploy's health check failed) play resumes and the resent action lands.
#[tokio::test]
async fn quiesce_refuses_creation_and_actions_then_release_resumes() {
    let state = new_state();
    let (code, token) = start_game(&state.lobby, None).await;
    let room = state.lobby.get_room(&code).unwrap();
    advance_until(&room, false, 3).await;
    let addr = serve(state.clone()).await;

    let (mut sock, _) = connect_async(format!("ws://{addr}/api/rooms/{code}/ws?token={token}"))
        .await
        .unwrap();
    recv_until(&mut sock, "GameState").await;

    let (n_before, hash_before, action) = {
        let g = room.lock().await;
        (
            g.action_log.len(),
            g.game.as_ref().unwrap().state_hash(),
            human_action(&g),
        )
    };

    let st = admin::quiesce(&state, Duration::from_secs(30)).await;
    assert!(st.paused);

    // Room creation: lobby API and HTTP 503.
    assert_eq!(
        state
            .lobby
            .create_room("Bob".into(), 2, None, None)
            .unwrap_err(),
        UPDATING
    );
    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/rooms"))
        .json(&json!({ "player_name": "Bob", "num_players": 2, "rules": "Standard" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);

    // Human action over the socket is answered with Paused.
    let msg = json!({ "type": "Action", "action": action });
    sock.send(Message::Text(msg.to_string())).await.unwrap();
    let paused = recv_until(&mut sock, "Paused").await;
    assert!(paused["retry_after_ms"].as_u64().unwrap() > 0);

    // Direct commits are refused too.
    {
        let mut g = room.lock().await;
        assert_eq!(g.apply_human_action(0, action.clone()).unwrap_err(), PAUSED);
        assert_eq!(g.action_log.len(), n_before);
        assert_eq!(g.game.as_ref().unwrap().state_hash(), hash_before);
    }
    assert_eq!(state.lobby.rooms.len(), 1);

    // Deploy check failed → release; the client's resend now commits.
    let st = admin::release(&state).await;
    assert!(!st.paused);
    assert!(st.paused_ms.is_some());
    sock.send(Message::Text(msg.to_string())).await.unwrap();
    let applied = recv_until(&mut sock, "ActionApplied").await;
    assert_eq!(applied["player"], 0);
    assert_eq!(room.lock().await.action_log.len(), n_before + 1);
    assert!(state.lobby.create_room("Bob".into(), 2, None, None).is_ok());
}

/// 11(d): if the deploy script dies while quiesced, the TTL releases.
#[tokio::test]
async fn ttl_auto_releases() {
    let state = new_state();
    let (code, _) = start_game(&state.lobby, None).await;
    let room = state.lobby.get_room(&code).unwrap();
    advance_until(&room, false, 1).await;

    admin::quiesce(&state, Duration::from_millis(300)).await;
    assert!(admin::status(&state).paused);
    assert!(
        state
            .lobby
            .create_room("Bob".into(), 2, None, None)
            .is_err()
    );

    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!admin::status(&state).paused);
    assert!(
        state.lobby.store.unreleased_quiesce().is_none(),
        "TTL task released and credited"
    );
    let mut g = room.lock().await;
    let a = human_action(&g);
    g.apply_human_action(0, a).unwrap();
}

/// 11(e): a running turn timer freezes during the quiesce (no timeout fires
/// even though wall-clock time exceeds it) and resumes with its remaining
/// time after release.
#[tokio::test]
async fn turn_timer_pauses_and_resumes_with_remaining_time() {
    let state = new_state();
    let (code, _) = start_game(&state.lobby, Some(2)).await;
    let room = state.lobby.get_room(&code).unwrap();
    advance_until(&room, false, 1).await;
    let n = room.lock().await.action_log.len();

    ws::drive_turn(room.clone()).await;
    admin::quiesce(&state, Duration::from_secs(30)).await;
    tokio::time::sleep(Duration::from_millis(3000)).await;
    {
        let mut g = room.lock().await;
        assert_eq!(g.action_log.len(), n, "timer fired during quiesce");
        assert!(g.check_turn_timeout().unwrap().is_none());
        let left = g.turn_remaining().unwrap();
        assert!(left > Duration::from_millis(1500), "remaining {left:?}");
    }

    admin::release(&state).await;
    let left = room.lock().await.turn_remaining().unwrap();
    assert!(
        left > Duration::from_millis(1500) && left <= Duration::from_secs(2),
        "remaining after release {left:?}"
    );
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(room.lock().await.action_log.len(), n, "fired too early");
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert!(
        room.lock().await.action_log.len() > n,
        "timer never fired after release"
    );
}

/// Bot moves are held during the quiesce and continue after release.
#[tokio::test]
async fn bot_turns_wait_out_the_quiesce() {
    let state = new_state();
    let (code, _) = start_game(&state.lobby, None).await;
    let room = state.lobby.get_room(&code).unwrap();
    advance_until(&room, true, 1).await;
    let n = room.lock().await.action_log.len();

    admin::quiesce(&state, Duration::from_secs(30)).await;
    ws::drive_turn(room.clone()).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(room.lock().await.action_log.len(), n);

    admin::release(&state).await;
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert!(room.lock().await.action_log.len() > n);
}

#[tokio::test]
async fn admin_http_endpoints() {
    let state = new_state();
    let app = admin::admin_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let c = reqwest::Client::new();

    let r = c
        .post(format!("http://{addr}/admin/quiesce"))
        .json(&json!({ "ttl_secs": 500 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "ttl above 120 s rejected");

    let v: Value = c
        .post(format!("http://{addr}/admin/quiesce"))
        .json(&json!({ "ttl_secs": 60 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["paused"], true);
    let v: Value = c
        .get(format!("http://{addr}/admin/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["paused"], true);
    let v: Value = c
        .post(format!("http://{addr}/admin/release"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["paused"], false);
    assert!(!state.lobby.store.is_paused());
}
