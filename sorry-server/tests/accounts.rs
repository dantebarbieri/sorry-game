//! Accounts integration (design §8) against the crate's in-process fake:
//! Hello admission, revocation, rated ledger delivery, and resume.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use game_accounts::client::unix_now;
use game_accounts::fake::FakeAccounts;
use game_accounts::{
    AccessClaims, AccountKind, AccountsClient, AccountsEvent, BotProfile, EventEnvelope,
    OutcomeKind, Terminal,
};
use serde_json::{Value, json};
use sorry_core::RandomStrategy;
use sorry_server::accounts::{Accounts, RATED_POOL};
use sorry_server::lobby::Lobby;
use sorry_server::room::{RoomPhase, SharedRoom};
use sorry_server::store::{LedgerMode, Store};
use sorry_server::{AppStateInner, build_app, resume};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message;
use uuid::Uuid;

const ISSUER: &str = "https://accounts.danteb.com";

struct Env {
    dir: tempfile::TempDir,
    fake: Arc<FakeAccounts>,
    accounts: Arc<Accounts>,
}

impl Env {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The game's own store must create its tables first (shared game.db).
        drop(Store::open_dir(dir.path()).unwrap());
        let path = dir.path().join("game.db");
        let url = format!(
            "sqlite:{}?mode=rwc",
            path.display().to_string().replace('\\', "/")
        );
        let store = game_accounts::Store::connect(&url).await.unwrap();
        let fake = Arc::new(FakeAccounts::default());
        fake.set_bots(
            ["Greedy", "Sidekick", "Random"]
                .iter()
                .map(|s| BotProfile {
                    strategy: s.to_string(),
                    strategy_version: "1".into(),
                    account_id: Uuid::new_v4(),
                    name: format!("{s}Bot"),
                })
                .collect(),
        );
        let now = unix_now();
        let client = AccountsClient::with_transport(ISSUER, "sorry", store, fake.clone(), now)
            .await
            .unwrap();
        client
            .apply_event(
                EventEnvelope {
                    seq: 1,
                    event: AccountsEvent::Snapshot {
                        revoked_sids: vec![],
                        suspended_accounts: vec![],
                        keys: fake.issuer.jwks(),
                    },
                },
                now,
            )
            .await
            .unwrap();
        client.refresh_bots().await.unwrap();
        let accounts = Arc::new(Accounts::new(client, ISSUER));
        accounts.reload_bots().await;
        Self {
            dir,
            fake,
            accounts,
        }
    }

    fn lobby(&self) -> Lobby {
        Lobby::with_store(10, Arc::new(Store::open_dir(self.dir.path()).unwrap()))
            .with_accounts(Some(self.accounts.clone()))
    }

    fn claims(&self, name: &str) -> AccessClaims {
        let now = unix_now();
        AccessClaims {
            iss: ISSUER.into(),
            sub: Uuid::new_v4(),
            sid: Uuid::new_v4(),
            aud: "sorry".into(),
            kind: AccountKind::Full,
            name: name.into(),
            flag: None,
            iat: now,
            exp: now + 600,
            kv: 1,
        }
    }

    async fn deliver(&self) {
        for _ in 0..50 {
            self.accounts.client.deliver_once(unix_now()).await.unwrap();
        }
    }
}

/// Signed-in Alice (seat 0) against three bot accounts, rated, Play Out.
async fn start_rated(env: &Env, lobby: &Lobby) -> (SharedRoom, Uuid) {
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let player = env.accounts.verify(&token).unwrap();
    let (code, _, _) = lobby
        .create_room("ignored".into(), 4, Some("PlayOut".into()), Some(&player))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let local_ref = {
        let mut g = room.lock().await;
        assert_eq!(g.players[0].name, "Alice");
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.configure_slot(2, "Bot:Sidekick").unwrap();
        g.configure_slot(3, "Bot:Random").unwrap();
        g.turn_timer_secs = Some(60);
        g.set_rated(true).unwrap();
        g.start_game().unwrap();
        assert_eq!(g.ledger, Some(LedgerMode::Rated));
        g.local_ref.clone().unwrap().parse().unwrap()
    };
    (room, local_ref)
}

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

#[tokio::test]
async fn rated_game_reports_open_outcomes_and_result() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let (room, local_ref) = start_rated(&env, &lobby).await;
    let mut n = 0;
    while step(&room).await {
        n += 1;
        assert!(n < 20_000, "game did not finish");
    }
    env.deliver().await;

    let m = env.fake.match_state(local_ref).expect("match delivered");
    assert_eq!(m.open.pool, RATED_POOL);
    assert!(m.open.rated);
    assert_eq!(m.open.variant, "PlayOut");
    assert_eq!(m.open.seats.len(), 4);
    assert!(!m.open.seats[0].bot);
    assert!(m.open.seats[1..].iter().all(|s| s.bot));
    assert!(!m.outcomes.is_empty());
    assert!(
        m.outcomes
            .iter()
            .all(|o| o.kind == OutcomeKind::Finished && o.place.is_some())
    );
    match m.terminal {
        Some(Terminal::Result(r)) => {
            let mut places: Vec<u16> = r.placements.iter().map(|p| p.place).collect();
            places.sort();
            assert_eq!(places, vec![1, 2, 3, 4]);
            assert!(r.moves > 0);
        }
        other => panic!("expected result, got {other:?}"),
    }
}

#[tokio::test]
async fn rated_game_resumes_with_accounts_and_lost_game_is_abandoned() {
    let env = Env::new().await;
    let local_ref = {
        let lobby = env.lobby();
        let (room, local_ref) = start_rated(&env, &lobby).await;
        for _ in 0..20 {
            assert!(step(&room).await);
        }
        local_ref
    };

    // Restart: the game comes back rated with Alice's account bound.
    let lobby = env.lobby();
    let restored = resume::restore_rooms(&lobby);
    assert_eq!(restored.len(), 1);
    {
        let g = restored[0].lock().await;
        assert!(g.rated);
        assert_eq!(g.ledger, Some(LedgerMode::Rated));
        assert!(g.players[0].account.is_some());
        assert!(
            g.players[1].account.is_none(),
            "bot accounts come from the strategy"
        );
    }
    let state = Arc::new(AppStateInner::new(lobby));
    resume::recover_ledger(&state, &env.accounts).await;
    env.deliver().await;
    assert!(env.fake.match_state(local_ref).unwrap().terminal.is_none());

    // A restart where the game can't come back abandons it.
    let state = Arc::new(AppStateInner::new(env.lobby()));
    resume::recover_ledger(&state, &env.accounts).await;
    env.deliver().await;
    assert!(matches!(
        env.fake.match_state(local_ref).unwrap().terminal,
        Some(Terminal::Abandon { .. })
    ));
}

#[tokio::test]
async fn rated_requires_play_out_four_seats_and_bot_accounts() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let player = env.accounts.verify(&token).unwrap();
    let (code, _, _) = lobby
        .create_room("x".into(), 4, Some("Standard".into()), Some(&player))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let mut g = room.lock().await;
    for s in 1..4 {
        g.configure_slot(s, "Bot:Greedy").unwrap();
    }
    g.turn_timer_secs = Some(60);
    g.set_rated(true).unwrap();
    assert!(g.start_game().unwrap_err().contains("Play Out"));
}

async fn spawn(lobby: Lobby) -> SocketAddr {
    let app = build_app(Arc::new(AppStateInner::new(lobby)), None);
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

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Next text frame as JSON, or `Err(close code)`.
async fn recv(ws: &mut Ws) -> Result<Value, u16> {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("ws timeout");
        match msg {
            Some(Ok(Message::Text(t))) => return Ok(serde_json::from_str(&t).unwrap()),
            Some(Ok(Message::Close(f))) => return Err(f.map_or(0, |f| u16::from(f.code))),
            Some(Ok(_)) => continue,
            None | Some(Err(_)) => return Err(0),
        }
    }
}

async fn hello(addr: SocketAddr, code: &str, seat_token: &str, access: &str) -> Ws {
    let url = format!("ws://{addr}/api/rooms/{code}/ws?token={seat_token}");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::Text(
        json!({"type": "Hello", "token": access}).to_string(),
    ))
    .await
    .unwrap();
    ws
}

#[tokio::test]
async fn hello_binds_seat_and_revocation_closes_with_4401() {
    let env = Env::new().await;
    let addr = spawn(env.lobby()).await;
    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api");

    let meta: Value = http
        .get(format!("{base}/meta"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["accounts"]["public_url"], ISSUER);
    assert_eq!(meta["accounts"]["rated_pool"], RATED_POOL);

    let alice = env.claims("Alice");
    let alice_token = env.fake.issuer.issue(&alice);
    let mallory_token = env.fake.issuer.issue(&env.claims("Mallory"));

    let bad = http
        .post(format!("{base}/rooms"))
        .bearer_auth("not-a-jwt")
        .json(&json!({"player_name": "x", "num_players": 4, "rules": "PlayOut"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);

    let created: Value = http
        .post(format!("{base}/rooms"))
        .bearer_auth(&alice_token)
        .json(&json!({"player_name": "spoofed", "num_players": 4, "rules": "PlayOut"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = created["room_code"].as_str().unwrap();
    let seat = created["session_token"].as_str().unwrap();

    // The seat's token alone is not enough: another account is refused.
    let mut ws = hello(addr, code, seat, &mallory_token).await;
    assert_eq!(recv(&mut ws).await.unwrap_err(), 1008);

    let mut ws = hello(addr, code, seat, &alice_token).await;
    let state = loop {
        let v = recv(&mut ws).await.unwrap();
        if v["type"] == "RoomState" {
            break v;
        }
    };
    assert_eq!(state["state"]["players"][0]["name"], "Alice");

    let rooms: Value = http
        .get(format!("{base}/me/rooms"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rooms[0]["room_code"], code);
    assert_eq!(rooms[0]["session_token"], seat);

    env.accounts
        .client
        .apply_event(
            EventEnvelope {
                seq: 2,
                event: AccountsEvent::Revoked {
                    sid: alice.sid,
                    until: unix_now() + 600,
                },
            },
            unix_now(),
        )
        .await
        .unwrap();
    loop {
        match recv(&mut ws).await {
            Ok(_) => continue,
            Err(code) => {
                assert_eq!(code, 4401);
                break;
            }
        }
    }
}

#[tokio::test]
async fn without_accounts_nothing_changes() {
    let addr = spawn(Lobby::new(10)).await;
    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api");
    let meta: Value = http
        .get(format!("{base}/meta"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(meta.get("accounts").is_none());
    let me = http.get(format!("{base}/me/rooms")).send().await.unwrap();
    assert_eq!(me.status(), 404);
    // A Bearer header is ignored rather than rejected.
    let created = http
        .post(format!("{base}/rooms"))
        .bearer_auth("whatever")
        .json(&json!({"player_name": "Bob", "num_players": 2}))
        .send()
        .await
        .unwrap();
    assert!(created.status().is_success());
}

#[test]
fn bot_manifest_covers_every_strategy() {
    let manifest: Value =
        serde_json::from_str(include_str!("../../bots.json")).expect("bots.json parses");
    assert_eq!(manifest["game"], "sorry");
    let bots = manifest["bots"].as_array().unwrap();
    let mut listed: Vec<&str> = bots
        .iter()
        .map(|b| b["strategy"].as_str().unwrap())
        .collect();
    listed.sort();
    let mut engine = sorry_server::strategies::available_strategies();
    engine.sort();
    assert_eq!(listed, engine);
    for b in bots {
        let name = b["name"].as_str().unwrap();
        assert!((3..=20).contains(&name.len()), "{name}");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }
}
