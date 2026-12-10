//! Deploy-gate admin commands (accounts design §8.5, §13.1):
//! `check-compat`, `export-replays` and `drain`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use serde_json::{Value, json};
use sorry_core::RandomStrategy;
use sorry_server::lobby::{Lobby, UPDATING};
use sorry_server::room::{RoomPhase, SharedRoom};
use sorry_server::store::Store;
use sorry_server::{AppStateInner, admin, compat};
use tokio::net::TcpListener;

fn persistent_lobby(dir: &Path) -> Lobby {
    Lobby::with_store(10, Arc::new(Store::open_dir(dir).unwrap()))
}

/// Alice (human) vs two bots on Play Out; returns the room.
async fn start_game(lobby: &Lobby) -> SharedRoom {
    let (code, _, _) = lobby
        .create_room("Alice".into(), 3, Some("PlayOut".into()), None)
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.configure_slot(2, "Bot:Sidekick").unwrap();
        g.start_game().unwrap();
    }
    room
}

/// Play `n` actions (or to the end when `n` is `None`).
async fn play(room: &SharedRoom, n: Option<usize>) {
    for _ in 0..n.unwrap_or(20_000) {
        let mut g = room.lock().await;
        if g.phase != RoomPhase::InGame {
            assert!(n.is_none(), "game ended too early");
            return;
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
    }
}

async fn local_ref(room: &SharedRoom) -> String {
    room.lock().await.local_ref.clone().unwrap()
}

fn sql(dir: &Path, stmt: &str, local_ref: &str) {
    let conn = rusqlite::Connection::open(dir.join("game.db")).unwrap();
    conn.execute(stmt, [local_ref]).unwrap();
}

fn game_admin(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_game-admin"))
        .args(args)
        .env_remove("STATE_DIR")
        .output()
        .unwrap()
}

#[tokio::test]
async fn check_compat_flags_rules_rev_and_hash_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let lobby = persistent_lobby(dir.path());
    let (a, b, c) = (
        start_game(&lobby).await,
        start_game(&lobby).await,
        start_game(&lobby).await,
    );
    for r in [&a, &b, &c] {
        play(r, Some(30)).await;
    }
    let (ra, rb, rc) = (
        local_ref(&a).await,
        local_ref(&b).await,
        local_ref(&c).await,
    );
    let state_dir = dir.path().to_str().unwrap();

    let report = compat::check_compat(&Store::open_read_only(dir.path()).unwrap()).unwrap();
    assert_eq!(report.active, 3);
    assert!(report.is_compatible(), "{report:?}");
    let out = game_admin(&["check-compat", "--state-dir", state_dir]);
    assert!(out.status.success(), "{out:?}");

    sql(
        dir.path(),
        "UPDATE game_rooms SET rules_rev = rules_rev + 1 WHERE local_ref = ?1",
        &rb,
    );
    sql(
        dir.path(),
        "UPDATE game_actions SET state_hash = 'tampered' WHERE local_ref = ?1 AND idx = 7",
        &rc,
    );

    let report = compat::check_compat(&Store::open_read_only(dir.path()).unwrap()).unwrap();
    assert_eq!(report.active, 3);
    let bad: Vec<_> = report
        .incompatible
        .iter()
        .map(|g| g.local_ref.as_str())
        .collect();
    assert_eq!(bad.len(), 2, "{report:?}");
    assert!(bad.contains(&rb.as_str()) && bad.contains(&rc.as_str()));
    assert!(!bad.contains(&ra.as_str()));
    let reasons: Vec<_> = report
        .incompatible
        .iter()
        .map(|g| g.reason.as_str())
        .collect();
    assert!(reasons.iter().any(|r| r.contains("rules_rev")));
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("state hash mismatch after action 7"))
    );

    let out = game_admin(&["check-compat", "--state-dir", state_dir]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&rb) && stdout.contains(&rc) && !stdout.contains(&ra));

    let out = game_admin(&["check-compat", "--state-dir", state_dir, "--json"]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["incompatible"].as_array().unwrap().len(), 2);

    // Read-only: the live store is untouched and its games still resume.
    assert_eq!(lobby.store.status(&ra).unwrap().as_deref(), Some("active"));
    assert!(game_admin(&["check-compat"]).status.code() == Some(2));
}

#[tokio::test]
async fn export_replays_writes_stored_and_rebuilt_bundles() {
    let dir = tempfile::tempdir().unwrap();
    let lobby = persistent_lobby(dir.path());
    let (a, b, live) = (
        start_game(&lobby).await,
        start_game(&lobby).await,
        start_game(&lobby).await,
    );
    play(&a, None).await;
    play(&b, None).await;
    play(&live, Some(10)).await;
    let (ra, rb, rl) = (
        local_ref(&a).await,
        local_ref(&b).await,
        local_ref(&live).await,
    );
    let stored_b = lobby.store.replay_bundle(&rb).unwrap().unwrap();
    // Simulate a finished game that predates replay recording.
    sql(
        dir.path(),
        "DELETE FROM game_replays WHERE local_ref = ?1",
        &rb,
    );

    let out_dir = tempfile::tempdir().unwrap();
    let report =
        compat::export_replays(&Store::open_read_only(dir.path()).unwrap(), out_dir.path())
            .unwrap();
    assert_eq!((report.stored, report.rebuilt), (1, 1), "{report:?}");
    assert!(report.failed.is_empty());
    let read = |r: &str| std::fs::read(out_dir.path().join(format!("{r}.json"))).unwrap();
    assert_eq!(read(&ra), lobby.store.replay_bundle(&ra).unwrap().unwrap());
    assert_eq!(
        read(&rb),
        stored_b,
        "rebuilt bundle matches what the room recorded"
    );
    assert!(!out_dir.path().join(format!("{rl}.json")).exists());

    let cli_out = tempfile::tempdir().unwrap();
    let out = game_admin(&[
        "export-replays",
        cli_out.path().to_str().unwrap(),
        "--state-dir",
        dir.path().to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_dir(cli_out.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn read_only_open_never_creates_a_store() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Store::open_read_only(dir.path()).is_err());
    assert!(!dir.path().join("game.db").exists());
}

#[tokio::test]
async fn drain_refuses_new_rooms_but_live_games_continue() {
    let state = Arc::new(AppStateInner::new(Lobby::new(10)));
    let room = start_game(&state.lobby).await;
    let app = admin::admin_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let c = reqwest::Client::new();
    let drain = |on: bool| {
        let c = c.clone();
        async move {
            c.post(format!("http://{addr}/admin/drain"))
                .json(&json!({ "on": on }))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    let v = drain(true).await;
    assert_eq!(
        (v["draining"].as_bool(), v["paused"].as_bool()),
        (Some(true), Some(false))
    );
    let err = state
        .lobby
        .create_room("Bob".into(), 2, None, None)
        .unwrap_err();
    assert_eq!(err, UPDATING);
    let n = room.lock().await.action_log.len();
    play(&room, Some(5)).await;
    assert_eq!(room.lock().await.action_log.len(), n + 5);
    assert!(admin::status(&state).draining);

    let v = drain(false).await;
    assert_eq!(v["draining"], false);
    state
        .lobby
        .create_room("Bob".into(), 2, None, None)
        .unwrap();

    let r = c
        .post(format!("http://{addr}/admin/drain"))
        .body("{}")
        .header("content-type", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}
