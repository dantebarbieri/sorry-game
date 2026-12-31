//! Durable ledger + resume-after-restart (accounts design §8.5) and replay
//! bundles (§8.6).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use sorry_core::{ActionNeeded, RandomStrategy};
use sorry_server::lobby::{Lobby, SessionRef};
use sorry_server::room::{RoomPhase, SharedRoom};
use sorry_server::store::{self, Store};
use sorry_server::{AppState, AppStateInner, build_app, resume};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message;

fn persistent_lobby(dir: &std::path::Path) -> Lobby {
    Lobby::with_store(10, Arc::new(Store::open_dir(dir).unwrap()))
}

/// Alice (human, slot 0) vs two bots on Play Out. Returns (code, token).
async fn start_game(lobby: &Lobby) -> (String, String) {
    let (code, token, _) = lobby
        .create_room("Alice".into(), 3, Some("PlayOut".into()), None)
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let mut g = room.lock().await;
    g.configure_slot(1, "Bot:Greedy").unwrap();
    g.configure_slot(2, "Bot:Sidekick").unwrap();
    g.start_game().unwrap();
    (code, token.to_string())
}

/// Advance one action: bots via their strategy, the human via Random.
async fn step(room: &SharedRoom) -> bool {
    let mut g = room.lock().await;
    if g.phase != RoomPhase::InGame {
        return false;
    }
    if g.is_current_player_bot() {
        g.apply_bot_action().unwrap();
    } else {
        let idx = g.current_player_index().unwrap();
        let action = g
            .game
            .as_ref()
            .unwrap()
            .get_bot_action(&RandomStrategy)
            .unwrap();
        g.apply_human_action(idx, action).unwrap();
    }
    true
}

async fn play_to_end(room: &SharedRoom) {
    for _ in 0..20_000 {
        if !step(room).await {
            return;
        }
    }
    panic!("game did not finish");
}

#[tokio::test]
async fn game_resumes_after_restart_and_finishes_with_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (code, token, hash_before, view_before, n_before) = {
        let lobby = persistent_lobby(dir.path());
        let (code, token) = start_game(&lobby).await;
        let room = lobby.get_room(&code).unwrap();
        for _ in 0..60 {
            assert!(step(&room).await, "game ended too early for this seed");
        }
        let g = room.lock().await;
        let game = g.game.as_ref().unwrap();
        (
            code,
            token,
            game.state_hash(),
            serde_json::to_value(g.player_view(0).unwrap()).unwrap(),
            g.action_log.len(),
        )
        // Lobby + store dropped here: the "process" exits.
    };

    let lobby = persistent_lobby(dir.path());
    let restored = resume::restore_rooms(&lobby);
    assert_eq!(restored.len(), 1);
    let room = lobby
        .get_room(&code)
        .expect("room restored under same code");
    {
        let g = room.lock().await;
        assert_eq!(g.phase, RoomPhase::InGame);
        assert_eq!(g.action_log.len(), n_before);
        assert_eq!(g.game.as_ref().unwrap().state_hash(), hash_before);
        assert_eq!(
            serde_json::to_value(g.player_view(0).unwrap()).unwrap(),
            view_before
        );
        assert!(g.players.iter().all(|p| !p.connected));
        assert_eq!(g.players[0].name, "Alice");
        assert_eq!(g.players[1].name, "Mia");
        assert_eq!(g.players[2].name, "Leo");
    }
    assert!(matches!(
        lobby.get_session(&token),
        Some(SessionRef::Player { slot: 0, .. })
    ));

    play_to_end(&room).await;
    let (local_ref, n_actions) = {
        let g = room.lock().await;
        assert_eq!(g.phase, RoomPhase::GameOver);
        assert_eq!(g.last_replay_ref, g.local_ref);
        assert_eq!(g.lobby_state().last_replay_ref, g.local_ref);
        (g.local_ref.clone().unwrap(), g.action_log.len())
    };
    assert_eq!(
        lobby.store.status(&local_ref).unwrap().as_deref(),
        Some(store::STATUS_FINISHED)
    );
    let bundle: Value =
        serde_json::from_slice(&lobby.store.replay_bundle(&local_ref).unwrap().unwrap()).unwrap();
    assert_eq!(bundle["replay_format"], 1);
    assert_eq!(bundle["game"], "sorry");
    assert_eq!(bundle["steps"].as_array().unwrap().len(), n_actions);
    assert_eq!(
        bundle["header"]["outcome"]["placements"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(bundle["history"]["rng_mode"], "split");

    // A second restart finds nothing left to resume.
    drop(lobby);
    let lobby = persistent_lobby(dir.path());
    assert!(resume::restore_rooms(&lobby).is_empty());
}

#[tokio::test]
async fn tampered_log_is_marked_unrecoverable() {
    let dir = tempfile::tempdir().unwrap();
    let local_ref = {
        let lobby = persistent_lobby(dir.path());
        let (code, _) = start_game(&lobby).await;
        let room = lobby.get_room(&code).unwrap();
        for _ in 0..10 {
            step(&room).await;
        }
        room.lock().await.local_ref.clone().unwrap()
    };
    {
        let conn = rusqlite::Connection::open(dir.path().join("game.db")).unwrap();
        conn.execute(
            "UPDATE game_actions SET state_hash = 'bogus' WHERE idx = 4",
            [],
        )
        .unwrap();
    }
    let lobby = persistent_lobby(dir.path());
    assert!(resume::restore_rooms(&lobby).is_empty());
    assert!(lobby.rooms.is_empty());
    assert_eq!(
        lobby.store.status(&local_ref).unwrap().as_deref(),
        Some(store::STATUS_UNRECOVERABLE)
    );
}

#[tokio::test]
async fn rules_rev_mismatch_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    {
        let lobby = persistent_lobby(dir.path());
        let (code, _) = start_game(&lobby).await;
        step(&lobby.get_room(&code).unwrap()).await;
    }
    {
        let conn = rusqlite::Connection::open(dir.path().join("game.db")).unwrap();
        conn.execute("UPDATE game_rooms SET rules_rev = rules_rev - 1", [])
            .unwrap();
    }
    let lobby = persistent_lobby(dir.path());
    assert!(resume::restore_rooms(&lobby).is_empty());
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

#[tokio::test]
async fn restored_seat_reconnects_and_shutdown_sends_1012() {
    let dir = tempfile::tempdir().unwrap();
    let (code, token) = {
        let lobby = persistent_lobby(dir.path());
        let (code, token) = start_game(&lobby).await;
        let room = lobby.get_room(&code).unwrap();
        // Stop on Alice's turn so the restored room is waiting on a human.
        loop {
            step(&room).await;
            let g = room.lock().await;
            if g.action_log.len() > 5 && !g.is_current_player_bot() {
                break;
            }
        }
        (code, token)
    };

    let state = Arc::new(AppStateInner::new(persistent_lobby(dir.path())));
    assert_eq!(resume::resume_games(&state).await, 1);
    let addr = serve(state.clone()).await;

    let (mut ws, _) = connect_async(format!("ws://{addr}/api/rooms/{code}/ws?token={token}"))
        .await
        .expect("restored token is accepted");
    let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(text) = first else {
        panic!("expected text, got {first:?}")
    };
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["type"], "GameState", "got {v}");
    assert!(
        v["turn_deadline_secs"].as_u64().is_some(),
        "turn timer restarted"
    );
    // Then who is playing, for a page that was reloaded mid-game.
    let Some(Ok(Message::Text(text))) = ws.next().await else {
        panic!("expected a room state")
    };
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["type"], "RoomState", "got {v}");
    assert_eq!(v["state"]["players"][1]["name"], "Mia");

    state.shutdown.send(true).unwrap();
    let close = loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
        {
            Some(Ok(Message::Close(frame))) => break frame,
            Some(Ok(_)) => continue,
            other => panic!("expected close frame, got {other:?}"),
        }
    };
    assert_eq!(u16::from(close.unwrap().code), 1012);
}

#[tokio::test]
async fn replay_endpoint_404_while_live_then_200() {
    let state = Arc::new(AppStateInner::new(Lobby::new(10)));
    let (code, _) = start_game(&state.lobby).await;
    let room = state.lobby.get_room(&code).unwrap();
    let addr = serve(state.clone()).await;
    let client = reqwest::Client::new();

    let local_ref = room.lock().await.local_ref.clone().unwrap();
    let url = format!("http://{addr}/api/replays/{local_ref}");
    assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
    assert_eq!(
        client
            .get(format!("http://{addr}/api/replays/nope"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    play_to_end(&room).await;
    let resp = client.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let bundle: Value = resp.json().await.unwrap();
    let steps = bundle["steps"].as_array().unwrap();
    assert_eq!(steps.len(), room.lock().await.action_log.len());
    assert!(matches!(
        serde_json::from_value::<sorry_core::PlayerView>(
            steps.last().unwrap()["view_after"].clone()
        )
        .unwrap()
        .action_needed,
        ActionNeeded::GameOver { .. }
    ));
}

#[tokio::test]
async fn game_saved_with_strategy_names_gets_friendly_ones() {
    let dir = tempfile::tempdir().unwrap();
    let code = {
        let lobby = persistent_lobby(dir.path());
        let (code, _, _) = lobby.create_room("Mia".into(), 3, None, None).unwrap();
        let room = lobby.get_room(&code).unwrap();
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.configure_slot(2, "Bot:Greedy").unwrap();
        // As rooms and matchmaking used to name them.
        g.players[1].name = "Bot (Greedy)".into();
        g.players[2].name = "Greedy".into();
        g.start_game().unwrap();
        code
    };
    for _ in 0..2 {
        let lobby = persistent_lobby(dir.path());
        assert_eq!(resume::restore_rooms(&lobby).len(), 1);
        let room = lobby.get_room(&code).unwrap();
        let g = room.lock().await;
        let names: Vec<_> = g.players.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Mia", "Leo", "Zoe"]);
    }
}
