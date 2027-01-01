//! Accounts integration (design §8) against the crate's in-process fake:
//! Hello admission, revocation, rated ledger delivery, and resume.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use game_accounts::client::unix_now;
use game_accounts::fake::FakeAccounts;
use game_accounts::protocol::{MatchSource, RoomStart, Seat, TimeControl};
use game_accounts::{
    AccessClaims, AccountKind, AccountsClient, AccountsEvent, BotProfile, EventEnvelope,
    OutcomeKind, Terminal,
};
use serde_json::{Value, json};
use sorry_core::RandomStrategy;
use sorry_server::accounts::{Accounts, CASUAL_POOL, RATED_POOL, SeatAccount};
use sorry_server::lobby::Lobby;
use sorry_server::queue::{CreateRoom, QueuedStart};
use sorry_server::room::{RoomPhase, SharedRoom};
use sorry_server::store::{LedgerMode, Store};
use sorry_server::{AppStateInner, build_app, resume};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message;
use uuid::Uuid;

const ISSUER: &str = "https://games.danteb.com";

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

/// Four signed-in humans (Alice in seat 0) matched into a rated Play Out
/// room by accounts, opened and started. Rated games are humans only.
async fn start_rated(env: &Env, lobby: &Lobby) -> (SharedRoom, Uuid) {
    let request_id = Uuid::new_v4();
    let seats: Vec<Seat> = (0..4)
        .map(|i| Seat {
            seat: i,
            account_id: Uuid::new_v4(),
            bot: false,
        })
        .collect();
    let code = lobby
        .create_queue_room(CreateRoom {
            request_id,
            seats: seats.clone(),
            pool: RATED_POOL.into(),
            rules_version: sorry_core::RULES_REV.to_string(),
            rated: true,
            time_control: TimeControl::Realtime { turn_secs: 60 },
            start: RoomStart::OnJoin,
            join_deadline: None,
        })
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let mut g = room.lock().await;
    g.players[0].name = "Alice".into();
    let q = g.queue.clone().unwrap();
    assert_eq!(q.mode, LedgerMode::Rated);
    let accounts: Vec<SeatAccount> = seats
        .iter()
        .map(|s| SeatAccount {
            account_id: s.account_id,
            bot: false,
            guest: false,
        })
        .collect();
    let mut open = sorry_server::accounts::open_match(
        q.local_ref,
        q.mode,
        &code,
        &accounts,
        g.turn_timer_secs,
        json!({ "seed": q.seed }),
    );
    open.source = MatchSource::Queue;
    open.request_id = Some(request_id);
    env.accounts
        .client
        .open_queued_match(open, q.join_deadline)
        .await
        .unwrap();
    g.start_game_with(Some(QueuedStart {
        mode: q.mode,
        seed: q.seed,
        local_ref: q.local_ref,
    }))
    .unwrap();
    assert_eq!(g.ledger, Some(LedgerMode::Rated));
    drop(g);
    (room, q.local_ref)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
    assert!(m.open.seats.iter().all(|s| !s.bot), "rated is humans only");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
        assert_eq!(g.ledger, Some(LedgerMode::Rated));
        assert!(g.players.iter().all(|p| p.account.is_some()));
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

/// Play until it's Alice's (seat 0) turn.
async fn to_alices_turn(room: &SharedRoom) {
    for _ in 0..1000 {
        if room.lock().await.current_player_index() == Some(0) {
            return;
        }
        assert!(step(room).await);
    }
    panic!("never Alice's turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rated_disconnect_forfeits_only_while_penalties_allowed() {
    const GRACE: Duration = Duration::from_millis(300);
    let env = Env::new().await;
    let lobby = env.lobby();
    let (room, local_ref) = start_rated(&env, &lobby).await;
    to_alices_turn(&room).await;
    {
        let mut g = room.lock().await;
        g.forfeit_grace = GRACE;
        g.players[0].connected = false;
        g.players[0].disconnected_at = Some(std::time::Instant::now());
    }

    // Accounts unhealthy: the grace runs out but nothing is recorded and
    // the seat stays Alice's (the turn timer autoplays it instead).
    env.accounts.override_penalties_allowed(Some(false));
    tokio::time::sleep(GRACE + Duration::from_millis(100)).await;
    {
        let mut g = room.lock().await;
        assert_eq!(g.forfeit_if_due(), Ok(None));
        assert_eq!(g.forfeit_pending(), None);
        assert_eq!(g.rated_disconnected_turn(), Some(0));
        assert!(!g.is_current_player_bot());
    }

    // Health recovers: the grace restarts in full from the recovery.
    env.accounts.override_penalties_allowed(Some(true));
    {
        let mut g = room.lock().await;
        assert_eq!(g.forfeit_if_due(), Ok(None));
        assert!(g.lobby_state().players.iter().all(|p| !p.taken_over));
        assert!(g.penalties_up_since.is_some());
        assert_eq!(g.forfeit_pending(), Some(0));
    }
    tokio::time::sleep(GRACE / 2).await;
    assert_eq!(room.lock().await.forfeit_if_due(), Ok(None));
    tokio::time::sleep(GRACE / 2 + Duration::from_millis(100)).await;
    {
        let mut g = room.lock().await;
        assert_eq!(g.forfeit_if_due(), Ok(Some(0)));
        assert!(g.is_current_player_bot(), "a bot plays out the seat");
        let seats = g.lobby_state().players;
        assert!(seats[0].taken_over, "players can tell the bot stands in");
        assert!(seats[1..].iter().all(|p| !p.taken_over));
        assert!(
            g.players[0].account.is_some(),
            "Alice stays the rated participant"
        );
    }
    env.deliver().await;
    let m = env.fake.match_state(local_ref).unwrap();
    assert!(
        m.outcomes
            .iter()
            .any(|o| o.seat == 0 && o.kind == OutcomeKind::Disconnect)
    );

    // The takeover bot finishes the game; Alice, the forfeiter, is last.
    let mut n = 0;
    while step(&room).await {
        n += 1;
        assert!(n < 20_000, "game did not finish");
    }
    env.deliver().await;
    match env.fake.match_state(local_ref).unwrap().terminal {
        Some(Terminal::Result(r)) => {
            let alice = r.placements.iter().find(|p| p.seat == 0).unwrap();
            assert_eq!(alice.place, 4);
        }
        other => panic!("expected result, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rated_reap_waits_for_penalties_and_restarts_grace() {
    const GRACE: Duration = Duration::from_millis(300);
    const LONG: Duration = Duration::from_secs(600);
    let env = Env::new().await;
    let lobby = env.lobby();
    let (room, local_ref) = start_rated(&env, &lobby).await;
    let code = {
        let mut g = room.lock().await;
        for p in &mut g.players {
            p.connected = false;
        }
        g.code.clone()
    };

    env.accounts.override_penalties_allowed(Some(false));
    tokio::time::sleep(GRACE + Duration::from_millis(100)).await;
    lobby.cleanup_stale_rooms(LONG, GRACE);
    assert!(lobby.get_room(&code).is_some(), "kept during the outage");

    env.accounts.override_penalties_allowed(Some(true));
    lobby.cleanup_stale_rooms(LONG, GRACE);
    assert!(
        lobby.get_room(&code).is_some(),
        "grace restarts on recovery"
    );
    tokio::time::sleep(GRACE / 2).await;
    lobby.cleanup_stale_rooms(LONG, GRACE);
    assert!(lobby.get_room(&code).is_some());

    tokio::time::sleep(GRACE / 2 + Duration::from_millis(100)).await;
    lobby.cleanup_stale_rooms(LONG, GRACE);
    assert!(lobby.get_room(&code).is_none(), "reaped after a full grace");
    env.deliver().await;
    assert!(matches!(
        env.fake.match_state(local_ref).unwrap().terminal,
        Some(Terminal::Abandon { .. })
    ));
}

/// Humans vs bots never counts for rating: a host room with bots reports
/// casual at most, and there is no way to ask for rated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn games_with_bots_are_casual() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let player = env.accounts.verify(&token).unwrap();
    let (code, _, _) = lobby
        .create_room("x".into(), 4, Some("PlayOut".into()), Some(&player))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let local_ref: Uuid = {
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.configure_slot(2, "Bot:Sidekick").unwrap();
        g.configure_slot(3, "Bot:Random").unwrap();
        g.start_game().unwrap();
        assert_eq!(g.ledger, Some(LedgerMode::Casual));
        g.local_ref.clone().unwrap().parse().unwrap()
    };
    env.deliver().await;
    let m = env.fake.match_state(local_ref).unwrap();
    assert!(!m.open.rated);
    assert_eq!(m.open.pool, CASUAL_POOL);
    assert_eq!(m.open.source, MatchSource::Room);
    // The old host toggle is gone from the protocol.
    assert!(
        serde_json::from_value::<sorry_server::messages::ClientMessage>(
            json!({"type": "SetRated", "rated": true})
        )
        .is_err()
    );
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
async fn party_link_returns_an_account_to_its_one_seat() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let party = Uuid::new_v4();
    let player = |name: &str| {
        let token = env.fake.issuer.issue(&env.claims(name));
        env.accounts.verify(&token).unwrap()
    };
    let (alice, bob) = (player("Alice"), player("Bob"));
    let seat = lobby
        .join_party(party, "ignored".into(), None, Some(&alice))
        .await
        .unwrap();
    let token = seat.token.to_string();

    // Another device: no stored session, same account.
    let again = lobby
        .join_party(party, "ignored".into(), None, Some(&alice))
        .await
        .unwrap();
    assert_eq!((again.token.as_str(), again.created), (&*token, false));

    // Signed out in the same browser: no second seat.
    let err = lobby
        .join_party(party, "Alice".into(), Some(&token), None)
        .await
        .unwrap_err();
    assert!(err.contains("Sign in"), "got: {err}");

    // Someone else signed in on the same browser gets their own seat.
    let other = lobby
        .join_party(party, "ignored".into(), Some(&token), Some(&bob))
        .await
        .unwrap();
    assert_eq!(other.player_index, 1);

    // The link itself is never reported to accounts.
    let room = lobby.get_room(&seat.code).unwrap();
    let mut room = room.lock().await;
    room.set_rules("PlayOut").unwrap();
    room.configure_slot(2, "Bot:Greedy").unwrap();
    room.configure_slot(3, "Bot:Sidekick").unwrap();
    room.start_game().unwrap();
    assert_eq!(room.ledger, Some(LedgerMode::Casual));
    drop(room);
    let entries = env.accounts.client.store().ledger_entries().await.unwrap();
    let config = &entries[0].1.open.item.config;
    assert_eq!(config["rules"], "PlayOut");
    assert!(config.get("party_id").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

async fn spawn_state(lobby: Lobby) -> (sorry_server::AppState, SocketAddr) {
    let state = Arc::new(AppStateInner::new(lobby));
    let app = build_app(state.clone(), None);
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
    (state, addr)
}

fn create_room_event(
    request_id: Uuid,
    humans: &[Uuid],
    bots: &[Uuid],
    pool: &str,
    rated: bool,
    join_deadline: Option<i64>,
) -> AccountsEvent {
    let seats = humans
        .iter()
        .map(|id| (id, false))
        .chain(bots.iter().map(|id| (id, true)))
        .enumerate()
        .map(|(i, (id, bot))| game_accounts::protocol::Seat {
            seat: i as u16,
            account_id: *id,
            bot,
        })
        .collect();
    AccountsEvent::CreateRoom {
        request_id,
        seats,
        pool: pool.into(),
        rules_version: sorry_core::RULES_REV.to_string(),
        variant: "PlayOut".into(),
        rated,
        time_control: game_accounts::protocol::TimeControl::Realtime { turn_secs: 60 },
        start: game_accounts::protocol::RoomStart::OnJoin,
        join_deadline,
    }
}

/// The room-request acks posted so far, as `(request_id path, body)`.
fn acks(env: &Env) -> Vec<(String, Value)> {
    env.fake
        .calls()
        .into_iter()
        .filter(|(m, p, _)| m == "POST" && p.starts_with("/internal/v1/room-requests/"))
        .map(|(_, p, b)| (p, b.unwrap_or_default()))
        .collect()
}

async fn join_queue_seat(http: &reqwest::Client, addr: SocketAddr, code: &str, access: &str) -> Ws {
    let joined: Value = http
        .post(format!("http://{addr}/api/rooms/{code}/join"))
        .bearer_auth(access)
        .json(&json!({"player_name": "ignored"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    hello(
        addr,
        code,
        joined["session_token"].as_str().unwrap(),
        access,
    )
    .await
}

async fn wait_for(ws: &mut Ws, ty: &str) -> Value {
    loop {
        let v = recv(ws).await.unwrap();
        if v["type"] == ty {
            return v;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_room_opens_with_accounts_once_everyone_joins() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let alice = env.claims("Alice");
    let bob = env.claims("Mia");
    let request_id = Uuid::new_v4();
    let bots = [
        env.accounts.bot_account("Greedy").unwrap(),
        env.accounts.bot_account("Random").unwrap(),
    ];
    let event = create_room_event(
        request_id,
        &[alice.sub, bob.sub],
        &bots,
        CASUAL_POOL,
        false,
        None,
    );
    sorry_server::queue::handle_event(&state, &env.accounts, event.clone()).await;
    // A redelivered request gets the same room.
    sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    let acks = acks(&env);
    assert_eq!(acks.len(), 2);
    assert!(acks[0].0.ends_with(&request_id.to_string()));
    assert_eq!(acks[0].1["state"], "created");
    assert_eq!(acks[0].1, acks[1].1);
    let code = acks[0].1["room_code"].as_str().unwrap().to_string();
    assert_eq!(state.lobby.rooms.len(), 1);

    // Seats are reserved: a stranger can't take one.
    let mallory = env.fake.issuer.issue(&env.claims("Mallory"));
    let refused = http
        .post(format!("http://{addr}/api/rooms/{code}/join"))
        .bearer_auth(&mallory)
        .json(&json!({"player_name": "m"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 400);

    let alice_token = env.fake.issuer.issue(&alice);
    let mut a = join_queue_seat(&http, addr, &code, &alice_token).await;
    let lobby_state = wait_for(&mut a, "RoomState").await;
    assert_eq!(lobby_state["state"]["queue"], "waiting");
    assert_eq!(lobby_state["state"]["players"][0]["name"], "Alice");
    assert_eq!(lobby_state["state"]["players"][2]["name"], "Mia");
    assert_eq!(lobby_state["state"]["players"][3]["name"], "Leo");
    // Host controls are locked.
    a.send(Message::Text(json!({"type": "StartGame"}).to_string()))
        .await
        .unwrap();
    let e = wait_for(&mut a, "Error").await;
    assert_eq!(e["code"], "queue_room");
    assert!(
        env.fake
            .calls()
            .iter()
            .all(|(m, p, _)| !(m == "PUT" && p.contains("/matches/")))
    );

    let bob_token = env.fake.issuer.issue(&bob);
    let mut b = join_queue_seat(&http, addr, &code, &bob_token).await;
    wait_for(&mut a, "GameState").await;
    wait_for(&mut b, "GameState").await;

    let room = state.lobby.get_room(&code).unwrap();
    let local_ref: Uuid = {
        let g = room.lock().await;
        // A matched player called Mia arrived, so that bot was renamed.
        let names: Vec<_> = g.players.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alice", "Mia", "Zoe", "Leo"]);
        assert_eq!(g.ledger, Some(LedgerMode::Casual));
        g.local_ref.clone().unwrap().parse().unwrap()
    };
    let m = env.fake.match_state(local_ref).expect("match opened");
    assert_eq!(m.open.source, MatchSource::Queue);
    assert_eq!(m.open.request_id, Some(request_id));
    assert_eq!(m.open.pool, CASUAL_POOL);
    assert!(!m.open.rated);
    assert_eq!(m.open.seats.len(), 4);
    assert!(m.open.seats[2].bot && m.open.seats[3].bot);

    // The first turn is published as a snapshot.
    let mut turn = false;
    for _ in 0..50 {
        turn = env
            .fake
            .calls()
            .iter()
            .any(|(_, p, _)| p.ends_with(&format!("{local_ref}/turn")));
        if turn {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(turn, "turn snapshot posted: {:?}", env.fake.calls());
}

/// Anything in the header but a good sign-in: garbage, empty, not a Bearer
/// token, expired, or for another game.
fn bad_sign_ins(env: &Env) -> Vec<String> {
    let mut expired = env.claims("Old");
    expired.iat -= 7200;
    expired.exp -= 7200;
    let mut other_game = env.claims("Old");
    other_game.aud = "skyjo".into();
    vec![
        "Bearer garbage".into(),
        "Bearer ".into(),
        String::new(),
        "Basic YTpi".into(),
        format!("Bearer {}", env.fake.issuer.issue(&expired)),
        format!("Bearer {}", env.fake.issuer.issue(&other_game)),
    ]
}

async fn post(addr: SocketAddr, path: &str, body: Value, auth: Option<&str>) -> (u16, Value) {
    let mut req = reqwest::Client::new()
        .post(format!("http://{addr}/api{path}"))
        .json(&body);
    if let Some(auth) = auth {
        req = req.header("authorization", auth);
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    let text = res.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

async fn open_seat(addr: SocketAddr, code: &str, seat: &Value) -> Ws {
    let token = seat["session_token"].as_str().unwrap();
    let url = format!("ws://{addr}/api/rooms/{code}/ws?token={token}");
    connect_async(&url).await.unwrap().0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn casual_rooms_are_created_joined_and_resumed_by_name() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let (status, ann) = post(
        addr,
        "/rooms",
        json!({"player_name": "Ann", "num_players": 2}),
        None,
    )
    .await;
    assert_eq!(status, 200, "{ann}");
    let code = ann["room_code"].as_str().unwrap().to_string();
    let join = format!("/rooms/{code}/join");
    let (status, bo) = post(addr, &join, json!({"player_name": "Bo"}), None).await;
    assert_eq!((status, &bo["player_index"]), (200, &json!(1)));

    let mut a = open_seat(addr, &code, &ann).await;
    let mut b = open_seat(addr, &code, &bo).await;
    wait_for(&mut b, "RoomState").await;
    a.send(Message::Text(json!({"type": "StartGame"}).to_string()))
        .await
        .unwrap();
    wait_for(&mut b, "GameState").await;

    // The seat's own token is enough to come back mid-game.
    drop(b);
    let mut b = open_seat(addr, &code, &bo).await;
    assert_eq!(wait_for(&mut b, "GameState").await["state"]["viewer"], 1);
    let players = wait_for(&mut b, "RoomState").await["state"]["players"].clone();
    assert_eq!(
        (&players[0]["name"], &players[1]["name"]),
        (&json!("Ann"), &json!("Bo"))
    );

    // Nobody had an account, so accounts never hears of it and anyone with
    // the link can watch it.
    let room = state.lobby.get_room(&code).unwrap();
    let local_ref = local_ref_of(&room).await;
    play_out(&room).await;
    env.deliver().await;
    assert!(env.fake.match_state(local_ref).is_none());
    assert_eq!(env.fake.history_count(), 0);
    assert_eq!(room.lock().await.lobby_state().last_replay_seats, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_sign_in_is_refused_rather_than_seated_by_name() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let body = json!({"player_name": "Ann", "num_players": 2});
    let (_, ann) = post(addr, "/rooms", body.clone(), None).await;
    let code = ann["room_code"].as_str().unwrap();
    let party = format!("/party/{}", Uuid::new_v4());
    for auth in bad_sign_ins(&env) {
        for path in ["/rooms", &format!("/rooms/{code}/join"), &party] {
            let (status, _) = post(addr, path, body.clone(), Some(&auth)).await;
            assert_eq!(status, 401, "{path} {auth:?}");
        }
    }
    assert_eq!(state.lobby.rooms.len(), 1);
    // The seat is still free.
    let (status, _) = post(addr, &format!("/rooms/{code}/join"), body, None).await;
    assert_eq!(status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matched_rooms_my_rooms_and_history_need_an_account() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let (_, ann) = post(
        addr,
        "/rooms",
        json!({"player_name": "Ann", "num_players": 2}),
        None,
    )
    .await;
    let http = reqwest::Client::new();
    let mine = format!("http://{addr}/api/me/rooms");
    assert_eq!(http.get(&mine).send().await.unwrap().status(), 401);
    let seat = ann["session_token"].as_str().unwrap();
    let res = http.get(&mine).bearer_auth(seat).send().await.unwrap();
    assert_eq!(res.status(), 401, "a seat's token is no sign-in");
    let (status, _) = post(addr, "/history/local", json!({}), None).await;
    assert_eq!(status, 401);

    let (alice, bob) = (env.claims("Alice"), env.claims("Bob"));
    let event = create_room_event(
        Uuid::new_v4(),
        &[alice.sub, bob.sub],
        &[
            env.accounts.bot_account("Greedy").unwrap(),
            env.accounts.bot_account("Random").unwrap(),
        ],
        CASUAL_POOL,
        false,
        None,
    );
    sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    let code = acks(&env)[0].1["room_code"].as_str().unwrap().to_string();
    let join = format!("/rooms/{code}/join");
    let refused = |name: &'static str| post(addr, &join, json!({ "player_name": name }), None);
    let (status, why) = refused("Alice").await;
    assert_eq!(status, 400);
    assert!(why.as_str().unwrap().contains("reserved"), "{why}");
    // Nor once a matched player has arrived.
    let token = env.fake.issuer.issue(&alice);
    let mut a = join_queue_seat(&http, addr, &code, &token).await;
    wait_for(&mut a, "RoomState").await;
    assert_eq!(refused("Bob").await.0, 400);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_seat_is_only_resumed_by_its_account() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let auth = format!("Bearer {token}");
    let body = json!({"player_name": "ignored", "num_players": 2});
    let (_, seat) = post(addr, "/rooms", body, Some(&auth)).await;
    let code = seat["room_code"].as_str().unwrap();
    let join = format!("/rooms/{code}/join");

    // Alice's name gets the free seat, and then nothing.
    let name = json!({"player_name": "Alice"});
    let (_, other) = post(addr, &join, name.clone(), None).await;
    assert_eq!(other["player_index"], 1);
    assert_eq!(post(addr, &join, name.clone(), None).await.0, 400);

    // Alice's seat token without her sign-in doesn't open the seat.
    let mut ws = open_seat(addr, code, &seat).await;
    ws.send(Message::Text(json!({"type": "Ping"}).to_string()))
        .await
        .unwrap();
    assert_eq!(recv(&mut ws).await.unwrap_err(), 1008);

    // The seat is still hers, also in the middle of the game.
    let room = state.lobby.get_room(code).unwrap();
    room.lock().await.start_game().unwrap();
    let (_, again) = post(addr, &join, name, Some(&auth)).await;
    assert_eq!(again["session_token"], seat["session_token"]);
    let mut ws = hello(addr, code, seat["session_token"].as_str().unwrap(), &token).await;
    assert_eq!(wait_for(&mut ws, "GameState").await["state"]["viewer"], 0);
}

/// While the server has lost touch with accounts it can't check anyone. That
/// must not look like a bad sign-in, or players would stop trying to return.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_seat_can_be_retried_while_accounts_reconnects() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let auth = format!("Bearer {token}");
    let body = json!({"player_name": "Alice", "num_players": 2});
    let (_, seat) = post(addr, "/rooms", body.clone(), Some(&auth)).await;
    let code = seat["room_code"].as_str().unwrap();

    env.accounts.client.verifier().require_snapshot().unwrap();
    let mut ws = hello(addr, code, seat["session_token"].as_str().unwrap(), &token).await;
    assert_eq!(recv(&mut ws).await.unwrap_err(), 1013);
    assert_eq!(post(addr, "/rooms", body.clone(), Some(&auth)).await.0, 503);
    assert_eq!(post(addr, "/rooms", body, None).await.0, 200);
}

/// Someone who played by name against an account can't open the replay, so the
/// room tells their page not to offer it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replay_is_only_offered_to_seats_that_can_open_it() {
    let env = Env::new().await;
    let (state, addr) = spawn_state(env.lobby()).await;
    let auth = format!("Bearer {}", env.fake.issuer.issue(&env.claims("Alice")));
    let body = json!({"player_name": "Bo", "num_players": 3});
    let (_, bo) = post(addr, "/rooms", body.clone(), None).await;
    let code = bo["room_code"].as_str().unwrap();
    post(addr, &format!("/rooms/{code}/join"), body, Some(&auth)).await;
    let room = state.lobby.get_room(code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(2, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
        assert_eq!(g.lobby_state().last_replay_seats, None);
    }
    play_out(&room).await;
    let replay = {
        let mut g = room.lock().await;
        let over = g.lobby_state();
        assert_eq!(over.last_replay_seats, Some(vec![1]));
        // It follows the player to another color.
        g.return_to_lobby().unwrap();
        g.take_slot(1, 2).unwrap();
        assert_eq!(g.lobby_state().last_replay_seats, Some(vec![2]));
        over.last_replay_ref.unwrap()
    };
    let url = format!("http://{addr}/api/replays/{replay}");
    let http = reqwest::Client::new();
    assert_eq!(http.get(&url).send().await.unwrap().status(), 404);
    let hers = http.get(&url).header("authorization", &auth).send().await;
    assert_eq!(hers.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_room_closes_on_conflict_cancel_and_deadline() {
    let env = Env::new().await;
    let (state, _) = spawn_state(env.lobby()).await;
    let bot = env.accounts.bot_account("Greedy").unwrap();

    // 409 on open: the room closes.
    let alice = env.claims("Alice");
    let event = create_room_event(
        Uuid::new_v4(),
        &[alice.sub],
        &[bot, bot, bot],
        CASUAL_POOL,
        false,
        None,
    );
    sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    let code = acks(&env)[0].1["room_code"].as_str().unwrap().to_string();
    let room = state.lobby.get_room(&code).unwrap();
    room.lock().await.players[0].connected = true;
    env.fake.fail_next(409);
    sorry_server::queue::maybe_start(&state, &room).await;
    for _ in 0..100 {
        if state.lobby.get_room(&code).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.lobby.get_room(&code).is_none());
    assert!(state.lobby.sessions.is_empty());

    // CancelRoom before everyone arrives.
    let request_id = Uuid::new_v4();
    let event = create_room_event(
        request_id,
        &[Uuid::new_v4()],
        &[bot, bot, bot],
        CASUAL_POOL,
        false,
        None,
    );
    sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    assert_eq!(state.lobby.rooms.len(), 1);
    sorry_server::queue::handle_event(
        &state,
        &env.accounts,
        AccountsEvent::CancelRoom { request_id },
    )
    .await;
    assert!(state.lobby.rooms.is_empty());

    // Nobody shows up before the join deadline.
    let humans: Vec<Uuid> = (0..4).map(|_| Uuid::new_v4()).collect();
    let event = create_room_event(
        Uuid::new_v4(),
        &humans,
        &[],
        RATED_POOL,
        true,
        Some(unix_now() + 1),
    );
    sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    assert_eq!(state.lobby.rooms.len(), 1);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(state.lobby.rooms.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_room_refuses_bad_requests() {
    let env = Env::new().await;
    let (state, _) = spawn_state(env.lobby()).await;
    let bot = env.accounts.bot_account("Greedy").unwrap();
    let human = Uuid::new_v4();
    let cases = [
        create_room_event(
            Uuid::new_v4(),
            &[human],
            &[bot, bot, bot],
            CASUAL_POOL,
            true,
            None,
        ),
        create_room_event(
            Uuid::new_v4(),
            &[human],
            &[bot, bot],
            CASUAL_POOL,
            false,
            None,
        ),
        create_room_event(
            Uuid::new_v4(),
            &[human, human],
            &[bot, bot],
            CASUAL_POOL,
            false,
            None,
        ),
        create_room_event(
            Uuid::new_v4(),
            &[human],
            &[bot, bot, Uuid::new_v4()],
            CASUAL_POOL,
            false,
            None,
        ),
        create_room_event(
            Uuid::new_v4(),
            &[human],
            &[bot, bot, bot],
            CASUAL_POOL,
            false,
            Some(unix_now() - 1),
        ),
        // Rated with any bot seat: humans vs bots is never rated.
        create_room_event(
            Uuid::new_v4(),
            &[human, Uuid::new_v4()],
            &[bot, bot],
            RATED_POOL,
            true,
            None,
        ),
    ];
    for event in cases {
        sorry_server::queue::handle_event(&state, &env.accounts, event).await;
    }
    let acks = acks(&env);
    assert_eq!(acks.len(), 6);
    assert!(acks.iter().all(|(_, b)| b["state"] == "failed"), "{acks:?}");
    assert_eq!(acks[5].1["reason"], "bot_present", "{acks:?}");
    assert!(state.lobby.rooms.is_empty());
}

// ---------------------------------------------------------------------------
// Game history (`PUT /internal/v1/history/{local_ref}`)
// ---------------------------------------------------------------------------

use game_accounts::protocol::{HistoryEnd, HistorySeatKind, SeatEnd, SeatResult};

async fn play_out(room: &SharedRoom) {
    let mut n = 0;
    while step(room).await {
        n += 1;
        assert!(n < 20_000, "game did not finish");
    }
}

async fn local_ref_of(room: &SharedRoom) -> Uuid {
    room.lock()
        .await
        .local_ref
        .clone()
        .unwrap()
        .parse()
        .unwrap()
}

/// Standard rules, three seats: Alice (full), an anonymous joiner and a bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standard_host_room_reports_history_with_anonymous_and_bot() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let claims = env.claims("Alice");
    let alice = env
        .accounts
        .verify(&env.fake.issuer.issue(&claims))
        .unwrap();
    let (code, _, _) = lobby
        .create_room("Alice".into(), 3, Some("Standard".into()), Some(&alice))
        .unwrap();
    lobby.join_room(&code, "Anon".into(), None).await.unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(2, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
        assert_eq!(g.ledger, None, "standard rules are not rated or ledgered");
    }
    let local_ref = local_ref_of(&room).await;
    play_out(&room).await;
    env.deliver().await;

    let h = env.fake.history(local_ref).expect("history delivered");
    assert_eq!(h.end, HistoryEnd::Completed);
    assert!(!h.rated);
    assert_eq!(h.variant, "Standard");
    assert_eq!(h.rules_version, sorry_core::RULES_REV.to_string());
    assert_eq!(h.facets["rules"], json!("standard"));
    assert_eq!(h.facets["num_players"], json!(3));
    assert!(h.replay.available);
    assert_eq!(h.seats.len(), 3);
    assert_eq!(h.seats[0].kind, HistorySeatKind::Full);
    assert_eq!(h.seats[0].account_id, Some(claims.sub));
    assert_eq!(h.seats[1].kind, HistorySeatKind::Anonymous);
    assert_eq!(h.seats[1].account_id, None);
    assert_eq!(h.seats[2].kind, HistorySeatKind::Bot);
    assert_eq!(h.seats[2].bot.as_ref().unwrap().strategy, "Greedy");
    assert!(h.seats[2].account_id.is_some(), "bot account bound");
    let winners: Vec<_> = h.seats.iter().filter(|s| s.place == Some(1)).collect();
    assert_eq!(winners.len(), 1);
    assert_eq!(winners[0].result, SeatResult::Win);
    assert_eq!(winners[0].score, Some(4.0));
    for s in &h.seats {
        assert_eq!(s.end, SeatEnd::Completed);
        assert!(s.side.is_some());
        assert_eq!(s.scores["pawns_home"], s.score.unwrap());
        if s.place != Some(1) {
            assert_eq!(s.result, SeatResult::Loss);
            assert!(s.score.unwrap() < 4.0);
        }
    }
    assert_eq!(env.fake.history_count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn play_out_reports_full_finish_order() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let alice = env
        .accounts
        .verify(&env.fake.issuer.issue(&env.claims("Alice")))
        .unwrap();
    let (code, _, _) = lobby
        .create_room("Alice".into(), 4, Some("PlayOut".into()), Some(&alice))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.configure_slot(2, "Bot:Sidekick").unwrap();
        g.configure_slot(3, "Bot:Random").unwrap();
        g.start_game().unwrap();
    }
    let local_ref = local_ref_of(&room).await;
    play_out(&room).await;
    env.deliver().await;
    let h = env.fake.history(local_ref).unwrap();
    let mut places: Vec<u16> = h.seats.iter().map(|s| s.place.unwrap()).collect();
    places.sort();
    assert_eq!(places, vec![1, 2, 3, 4]);
    assert_eq!(h.pool, CASUAL_POOL);
    assert_eq!(h.metadata["finish_order"].as_array().unwrap().len(), 4);
    assert_eq!(h.facets["rules"], json!("play_out"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rated_forfeit_is_reported_as_forfeit() {
    const GRACE: Duration = Duration::from_millis(200);
    let env = Env::new().await;
    let lobby = env.lobby();
    let (room, local_ref) = start_rated(&env, &lobby).await;
    to_alices_turn(&room).await;
    env.accounts.override_penalties_allowed(Some(true));
    {
        let mut g = room.lock().await;
        g.forfeit_grace = GRACE;
        g.players[0].connected = false;
        g.players[0].disconnected_at = Some(std::time::Instant::now());
        assert_eq!(g.forfeit_if_due(), Ok(None));
    }
    tokio::time::sleep(GRACE + Duration::from_millis(100)).await;
    assert_eq!(room.lock().await.forfeit_if_due(), Ok(Some(0)));
    play_out(&room).await;
    env.deliver().await;
    let h = env.fake.history(local_ref).unwrap();
    assert!(h.rated);
    assert_eq!(h.pool, RATED_POOL);
    assert_eq!(h.seats[0].kind, HistorySeatKind::Full, "still Alice's seat");
    assert_eq!(h.seats[0].end, SeatEnd::Forfeit);
    assert_eq!(h.seats[0].place, Some(4));
    assert_eq!(h.seats[0].result, SeatResult::Loss);
    assert!(
        h.seats[1..]
            .iter()
            .all(|s| s.end == SeatEnd::OpponentForfeit)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_game_is_abandoned() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let alice = env
        .accounts
        .verify(&env.fake.issuer.issue(&env.claims("Alice")))
        .unwrap();
    let (code, _, _) = lobby
        .create_room("Alice".into(), 2, Some("Standard".into()), Some(&alice))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
        g.game.as_mut().unwrap().set_max_turns(6);
    }
    let local_ref = local_ref_of(&room).await;
    play_out(&room).await;
    env.deliver().await;
    let h = env.fake.history(local_ref).unwrap();
    assert_eq!(h.end, HistoryEnd::Abandoned);
    assert_eq!(h.metadata["truncated"], json!(true));
    assert!(
        h.seats.iter().all(|s| s.result == SeatResult::None
            && s.place.is_none()
            && s.end == SeatEnd::Abandoned)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reaped_game_is_abandoned_with_replay() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let alice = env
        .accounts
        .verify(&env.fake.issuer.issue(&env.claims("Alice")))
        .unwrap();
    let (code, _, _) = lobby
        .create_room("Alice".into(), 2, Some("Standard".into()), Some(&alice))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
    }
    let local_ref = local_ref_of(&room).await;
    for _ in 0..10 {
        assert!(step(&room).await);
    }
    for p in &mut room.lock().await.players {
        p.connected = false;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    lobby.cleanup_stale_rooms(Duration::from_secs(600), Duration::from_millis(10));
    assert!(lobby.get_room(&code).is_none());
    assert!(
        lobby
            .store
            .replay_bundle(&local_ref.to_string())
            .unwrap()
            .is_some()
    );
    env.deliver().await;
    let h = env.fake.history(local_ref).unwrap();
    assert_eq!(h.end, HistoryEnd::Abandoned);
    assert!(h.replay.available);
    assert!(h.seats.iter().all(|s| s.result == SeatResult::None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_and_anonymous_only_games_are_not_reported() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let mut claims = env.claims("Guest");
    claims.kind = AccountKind::Guest;
    let guest = env
        .accounts
        .verify(&env.fake.issuer.issue(&claims))
        .unwrap();
    let mut refs = vec![];
    for player in [Some(&guest), None] {
        let (code, _, _) = lobby
            .create_room("p".into(), 2, Some("Standard".into()), player)
            .unwrap();
        let room = lobby.get_room(&code).unwrap();
        {
            let mut g = room.lock().await;
            g.configure_slot(1, "Bot:Greedy").unwrap();
            g.start_game().unwrap();
        }
        refs.push(local_ref_of(&room).await);
        play_out(&room).await;
    }
    // Bots only (no human action) is not reported either.
    let alice = env
        .accounts
        .verify(&env.fake.issuer.issue(&env.claims("Alice")))
        .unwrap();
    let (code, _, _) = lobby
        .create_room("Alice".into(), 2, Some("Standard".into()), Some(&alice))
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    room.lock().await.start_game().unwrap_or(());
    env.deliver().await;
    for r in refs {
        assert!(env.fake.history(r).is_none());
    }
    assert_eq!(env.fake.history_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rolled_back_action_stages_no_history() {
    use game_accounts::protocol::ReplayRef;
    use sorry_server::history::{HistoryInput, build_report};
    use sorry_server::store::{ActionRecord, GameConfig, LedgerStage, SeatRecord};
    let env = Env::new().await;
    let store = Store::open_dir(env.dir.path()).unwrap();
    let seats = vec![
        SeatRecord {
            name: "Alice".into(),
            kind: "Human".into(),
            bot_strategy: None,
            session_token: None,
            account_id: Some(Uuid::new_v4()),
            guest: false,
        },
        SeatRecord {
            name: "Bot".into(),
            kind: "Bot".into(),
            bot_strategy: Some("Greedy".into()),
            session_token: None,
            account_id: None,
            guest: false,
        },
    ];
    let config = GameConfig {
        seed: 1,
        rules: "Standard".into(),
        num_players: 2,
        creator: 0,
        turn_timer_secs: None,
        strategy_names: vec!["Human".into(), "Greedy".into()],
        ledger: None,
        started_at: Some(unix_now()),
        forfeits: vec![],
        finished_reported: vec![],
        human_actions: 1,
        seat_sides: None,
        party_id: None,
    };
    let report = build_report(HistoryInput {
        seats: &seats,
        config: &config,
        game: None,
        moves: 1,
        abandoned: true,
        replay: ReplayRef::unavailable(),
        ended_at: unix_now(),
    })
    .unwrap();
    let rec = sorry_server::store::GameRoomRecord {
        local_ref: "r1".into(),
        room_code: "CODE".into(),
        seats,
        config: config.clone(),
        rules_rev: sorry_core::RULES_REV,
        engine_build: "test".into(),
    };
    store.create_game(&rec, &[]).unwrap();
    let action = ActionRecord {
        idx: 0,
        actor_seat: 0,
        action_json: "{}".into(),
        state_hash: "h".into(),
    };
    store
        .append_action("r1", &action, &config, None, &[])
        .unwrap();
    // Duplicate action index: the transaction fails, so nothing is staged.
    let stage = LedgerStage::History(Box::new(report.clone()));
    assert!(
        store
            .append_action("r1", &action, &config, None, std::slice::from_ref(&stage))
            .is_err()
    );
    assert!(store.history_report("r1").unwrap().is_none());
    // A valid commit stages it; an identical restage is a no-op.
    let next = ActionRecord { idx: 1, ..action };
    store
        .append_action("r1", &next, &config, None, std::slice::from_ref(&stage))
        .unwrap();
    store
        .set_status_with("r1", "finished", std::slice::from_ref(&stage))
        .unwrap();
    assert_eq!(store.history_report("r1").unwrap(), Some(report));
}

/// `/api/replays/{local_ref}` for an account game: participants only, and
/// everyone else gets 404. Live games are 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_endpoint_requires_a_seated_account() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let alice_token = env.fake.issuer.issue(&env.claims("Alice"));
    let alice = env.accounts.verify(&alice_token).unwrap();
    let other_token = env.fake.issuer.issue(&env.claims("Mallory"));
    let (code, _, _) = lobby
        .create_room("Alice".into(), 2, Some("Standard".into()), Some(&alice))
        .unwrap();
    let (anon_code, _, _) = lobby
        .create_room("Anon".into(), 2, Some("Standard".into()), None)
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    let anon_room = lobby.get_room(&anon_code).unwrap();
    for r in [&room, &anon_room] {
        let mut g = r.lock().await;
        g.configure_slot(1, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
    }
    let local_ref = local_ref_of(&room).await;
    let anon_ref = local_ref_of(&anon_room).await;
    let (_state, addr) = spawn_state(lobby).await;
    let http = reqwest::Client::new();
    let get = |r: Uuid, token: Option<&str>| {
        let mut req = http.get(format!("http://{addr}/api/replays/{r}"));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        req.send()
    };
    assert_eq!(
        get(local_ref, Some(&alice_token)).await.unwrap().status(),
        404,
        "live"
    );
    play_out(&room).await;
    play_out(&anon_room).await;
    assert_eq!(get(local_ref, None).await.unwrap().status(), 404);
    assert_eq!(
        get(local_ref, Some(&other_token)).await.unwrap().status(),
        404
    );
    assert_eq!(get(local_ref, Some("garbage")).await.unwrap().status(), 404);
    let ok = get(local_ref, Some(&alice_token)).await.unwrap();
    assert_eq!(ok.status(), 200);
    let body: Value = ok.json().await.unwrap();
    assert_eq!(body["replay_format"], json!(sorry_core::REPLAY_FORMAT));
    assert_eq!(
        get(anon_ref, None).await.unwrap().status(),
        200,
        "anonymous stays open"
    );
}

/// The replay endpoint fails closed when the game's seat record is
/// missing (404) or unreadable (500), even for a game that was anonymous.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_endpoint_fails_closed_without_seat_record() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let mut refs = vec![];
    for _ in 0..2 {
        let (code, _, _) = lobby
            .create_room("Anon".into(), 2, Some("Standard".into()), None)
            .unwrap();
        let room = lobby.get_room(&code).unwrap();
        {
            let mut g = room.lock().await;
            g.configure_slot(1, "Bot:Greedy").unwrap();
            g.start_game().unwrap();
        }
        let r = local_ref_of(&room).await;
        play_out(&room).await;
        refs.push(r);
    }
    let (_state, addr) = spawn_state(lobby).await;
    let get = |r: Uuid| reqwest::get(format!("http://{addr}/api/replays/{r}"));
    assert_eq!(get(refs[0]).await.unwrap().status(), 200);

    let db = rusqlite::Connection::open(env.dir.path().join("game.db")).unwrap();
    db.execute(
        "DELETE FROM game_rooms WHERE local_ref = ?1",
        [refs[0].to_string()],
    )
    .unwrap();
    db.execute(
        "UPDATE game_rooms SET seats = 'not json' WHERE local_ref = ?1",
        [refs[1].to_string()],
    )
    .unwrap();
    assert_eq!(get(refs[0]).await.unwrap().status(), 404, "missing record");
    assert_eq!(
        get(refs[1]).await.unwrap().status(),
        500,
        "unreadable record"
    );
}

// ---------------------------------------------------------------------------
// Browser-played games (`POST /api/history/local`)
// ---------------------------------------------------------------------------

/// A finished local game: human Red (seat 0) against Greedy Yellow and
/// Sidekick Green, played with the server's engine.
fn local_game_body(client_game_id: Uuid, seed: u64) -> Value {
    local_game_body_with(client_game_id, seed, "Standard")
}

fn local_game_body_with(client_game_id: Uuid, seed: u64, rules: &str) -> Value {
    use sorry_core::{GreedyStrategy, InteractiveGame, StandardRules};
    let sides = vec![0u8, 2, 3];
    let mut game = InteractiveGame::new_with_strategy_names(
        Box::new(StandardRules::from_name(rules, Some(sides)).unwrap()),
        vec!["Human".into(), "Greedy".into(), "Sidekick".into()],
        seed,
    )
    .unwrap();
    let mut actions = vec![];
    while !game.is_over() {
        let a = game.get_bot_action(&GreedyStrategy).unwrap();
        game.apply_action(a.clone()).unwrap();
        actions.push(a);
    }
    let now = chrono_like(unix_now());
    json!({
        "schema": 1,
        "client_game_id": client_game_id,
        "rules_rev": sorry_core::RULES_REV,
        "engine_build": "wasm-test",
        "started_at": chrono_like(unix_now() - 300),
        "ended_at": now,
        "human_seat": 0,
        "record": {
            "rules": rules,
            "seed": seed,
            "seats": [
                { "side": 0 },
                { "side": 2, "strategy": "Greedy" },
                { "side": 3, "strategy": "Sidekick" },
            ],
            "actions": actions,
        }
    })
}

fn chrono_like(secs: i64) -> String {
    // RFC 3339 in UTC without pulling chrono into the tests.
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

async fn post_local(
    http: &reqwest::Client,
    addr: SocketAddr,
    token: Option<&str>,
    body: &Value,
) -> (u16, Value) {
    let mut req = http
        .post(format!("http://{addr}/api/history/local"))
        .body(serde_json::to_vec(body).unwrap())
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    (status, res.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_game_is_verified_stored_and_reported() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let claims = env.claims("Alice");
    let token = env.fake.issuer.issue(&claims);
    let other = env.fake.issuer.issue(&env.claims("Mallory"));
    let id = Uuid::new_v4();
    let body = local_game_body(id, 42);

    let (status, res) = post_local(&http, addr, Some(&token), &body).await;
    assert_eq!(status, 200, "{res}");
    assert_eq!(res["status"], "stored");
    let local_ref: Uuid = res["local_ref"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        local_ref,
        sorry_server::local_history::local_ref(claims.sub, id)
    );
    assert_eq!(res["replay_url"], format!("/replay/{local_ref}"));

    // Same body again: duplicate. A different body for the same id: 409.
    let (status, res) = post_local(&http, addr, Some(&token), &body).await;
    assert_eq!((status, res["status"].as_str()), (200, Some("duplicate")));
    let mut changed = body.clone();
    changed["engine_build"] = json!("other");
    assert_eq!(post_local(&http, addr, Some(&token), &changed).await.0, 409);
    // The same client id from another account is a different game.
    assert_eq!(post_local(&http, addr, Some(&other), &body).await.0, 200);

    env.deliver().await;
    let h = env.fake.history(local_ref).expect("history delivered");
    assert_eq!(h.end, HistoryEnd::Completed);
    assert!(!h.rated);
    assert_eq!(h.pool, "sorry:casual-standard");
    assert_eq!(h.facets["mode"], json!("local"));
    assert_eq!(h.facets["num_players"], json!(3));
    assert!(h.replay.available);
    assert_eq!(h.seats.len(), 3);
    assert_eq!(h.seats[0].kind, HistorySeatKind::Full);
    assert_eq!(h.seats[0].account_id, Some(claims.sub));
    assert_eq!(h.seats[0].side.as_deref(), Some("Red"));
    for (s, strategy, side, name) in [
        (1, "Greedy", "Yellow", "Mia"),
        (2, "Sidekick", "Green", "Leo"),
    ] {
        let seat = &h.seats[s];
        assert_eq!(seat.display_name.as_deref(), Some(name));
        assert_eq!(seat.kind, HistorySeatKind::Bot);
        assert_eq!(seat.bot.as_ref().unwrap().strategy, strategy);
        assert_eq!(
            seat.account_id,
            env.accounts.bot_account(strategy),
            "bot account linked"
        );
        assert!(seat.account_id.is_some());
        assert_eq!(seat.side.as_deref(), Some(side));
    }
    assert_eq!(h.seats.iter().filter(|s| s.place == Some(1)).count(), 1);
    assert!(h.duration_secs >= 299 && h.duration_secs <= 310);

    // Replay: the submitter only.
    let get = |t: Option<&str>| {
        let mut req = http.get(format!("http://{addr}/api/replays/{local_ref}"));
        if let Some(t) = t {
            req = req.bearer_auth(t);
        }
        req.send()
    };
    assert_eq!(get(Some(&token)).await.unwrap().status(), 200);
    assert_eq!(get(Some(&other)).await.unwrap().status(), 404);
    assert_eq!(get(None).await.unwrap().status(), 404);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_grudges_games_are_kept_apart_in_history() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let body = local_game_body_with(Uuid::new_v4(), 42, "PlayOut+Grudges3");
    let (status, res) = post_local(&http, addr, Some(&token), &body).await;
    assert_eq!(status, 200, "{res}");
    env.deliver().await;
    let h = env
        .fake
        .history(res["local_ref"].as_str().unwrap().parse().unwrap())
        .expect("history delivered");
    assert!(!h.rated);
    assert_eq!(h.pool, "sorry:casual-grudges");
    assert_eq!(h.variant, "PlayOut+Grudges3");
    assert_eq!(h.facets["rules"], json!("play_out"));
    assert_eq!(h.facets["hand_size"], json!(3));
    let mut places: Vec<_> = h.seats.iter().map(|s| s.place.unwrap()).collect();
    places.sort();
    assert_eq!(places, [1, 2, 3]);

    let mut bad = local_game_body(Uuid::new_v4(), 42);
    bad["record"]["rules"] = json!("PlayOut+Grudges9");
    assert_eq!(post_local(&http, addr, Some(&token), &bad).await.0, 422);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_game_auth_guest_and_rejections() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let body = local_game_body(Uuid::new_v4(), 7);

    assert_eq!(post_local(&http, addr, None, &body).await.0, 401);
    assert_eq!(post_local(&http, addr, Some("garbage"), &body).await.0, 401);

    let mut guest = env.claims("Guest");
    guest.kind = AccountKind::Guest;
    let guest = env.fake.issuer.issue(&guest);
    let (status, res) = post_local(&http, addr, Some(&guest), &body).await;
    assert_eq!((status, res), (200, json!({ "status": "ignored" })));

    let reject = |mutate: &dyn Fn(&mut Value)| {
        let mut b = local_game_body(Uuid::new_v4(), 7);
        mutate(&mut b);
        b
    };
    // Unfinished.
    let unfinished = reject(&|b| {
        b["record"]["actions"].as_array_mut().unwrap().pop();
    });
    let (status, res) = post_local(&http, addr, Some(&token), &unfinished).await;
    assert_eq!((status, &res["error"]), (422, &json!("invalid_record")));
    // Illegal: a different seed makes the logged moves illegal.
    let illegal = reject(&|b| b["record"]["seed"] = json!(8));
    assert_eq!(post_local(&http, addr, Some(&token), &illegal).await.0, 422);
    // Pass-and-play (two humans) and no human are rejected.
    let two_humans = reject(&|b| b["record"]["seats"][1] = json!({ "side": 2 }));
    assert_eq!(
        post_local(&http, addr, Some(&token), &two_humans).await.0,
        422
    );
    let wrong_seat = reject(&|b| b["human_seat"] = json!(1));
    assert_eq!(
        post_local(&http, addr, Some(&token), &wrong_seat).await.0,
        422
    );
    let rules = reject(&|b| b["rules_rev"] = json!(sorry_core::RULES_REV + 1));
    let (status, res) = post_local(&http, addr, Some(&token), &rules).await;
    assert_eq!((status, &res["error"]), (422, &json!("unsupported_rules")));
    assert_eq!(env.fake.history_count(), 0);
    env.deliver().await;
    assert_eq!(env.fake.history_count(), 0, "nothing stored or reported");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_game_submissions_are_rate_limited() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let junk = json!({ "schema": 1 });
    for _ in 0..sorry_server::local_history::RATE_LIMIT {
        assert_eq!(post_local(&http, addr, Some(&token), &junk).await.0, 422);
    }
    assert_eq!(post_local(&http, addr, Some(&token), &junk).await.0, 429);
    let other = env.fake.issuer.issue(&env.claims("Bob"));
    assert_eq!(post_local(&http, addr, Some(&other), &junk).await.0, 422);
}

// ---------------------------------------------------------------------------
// Public links to replays
// ---------------------------------------------------------------------------

/// One HTTP answer: status, headers and raw text.
async fn ask(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> (u16, reqwest::header::HeaderMap, String) {
    let url = format!("http://{addr}{path}");
    let mut req = reqwest::Client::new().request(method.parse().unwrap(), url);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let res = req.send().await.unwrap();
    let (status, headers) = (res.status().as_u16(), res.headers().clone());
    (status, headers, res.text().await.unwrap())
}

/// The link after a share request, which must work.
async fn share(addr: SocketAddr, method: &str, game: Uuid, token: &str) -> Option<String> {
    let path = format!("/api/replays/{game}/share");
    let (status, headers, text) = ask(addr, method, &path, Some(token)).await;
    assert_eq!(status, 200, "{method}: {text}");
    assert_eq!(headers["cache-control"], "private, no-store");
    let body: Value = serde_json::from_str(&text).unwrap();
    body["url"].as_str().map(String::from)
}

async fn shares(addr: SocketAddr, token: &str) -> Value {
    let (status, headers, text) = ask(addr, "GET", "/api/shares", Some(token)).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(headers["cache-control"], "private, no-store");
    serde_json::from_str(&text).unwrap()
}

/// A started room of `rules` for these people and one Greedy bot.
async fn table(
    lobby: &Lobby,
    rules: &str,
    people: &[(&str, Option<&game_accounts::auth::Player>)],
) -> SharedRoom {
    let seats = people.len() + 1;
    let (name, account) = people[0];
    let (code, _, _) = lobby
        .create_room(name.into(), seats, Some(rules.into()), account)
        .unwrap();
    for (name, account) in &people[1..] {
        lobby
            .join_room(&code, name.to_string(), *account)
            .await
            .unwrap();
    }
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        g.configure_slot(seats - 1, "Bot:Greedy").unwrap();
        g.start_game().unwrap();
    }
    room
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn players_share_a_replay_with_links_of_their_own() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let alice_token = env.fake.issuer.issue(&env.claims("Alice"));
    let alice = env.accounts.verify(&alice_token).unwrap();
    let stranger = env.fake.issuer.issue(&env.claims("Mallory"));
    let mut claims = env.claims("Guest-Gwendolyn");
    claims.kind = AccountKind::Guest;
    let guest_token = env.fake.issuer.issue(&claims);
    let guest = env.accounts.verify(&guest_token).unwrap();

    let people = [("x", Some(&alice)), ("x", Some(&guest)), ("Zebulon", None)];
    let room = table(&lobby, "PlayOut+Grudges3", &people).await;
    let (code, bot_name, sessions) = {
        let g = room.lock().await;
        let tokens = g.players.iter().filter_map(|p| p.session_token.as_ref());
        let sessions: Vec<String> = tokens.map(|t| t.to_string()).collect();
        (g.code.clone(), g.players[3].name.clone(), sessions)
    };
    assert_eq!(sessions.len(), 3);
    let game = local_ref_of(&room).await;
    let anonymous = table(&lobby, "Standard", &[("Zebulon", None)]).await;
    let anonymous_game = local_ref_of(&anonymous).await;
    let (_state, addr) = spawn_state(lobby).await;

    let missing = ask(addr, "GET", "/api/replays/nothing", Some(&alice_token)).await;
    let refused = async |method: &str, game: Uuid, token: Option<&str>| {
        let path = format!("/api/replays/{game}/share");
        let (status, headers, text) = ask(addr, method, &path, token).await;
        assert_eq!((status, &text), (404, &missing.2), "{method} {token:?}");
        assert_eq!(headers["cache-control"], "private, no-store");
    };
    for method in ["GET", "POST", "DELETE"] {
        refused(method, game, Some(&alice_token)).await;
    }
    play_out(&room).await;
    play_out(&anonymous).await;
    for method in ["GET", "POST", "DELETE"] {
        for token in [None, Some("garbage"), Some(stranger.as_str())] {
            refused(method, game, token).await;
        }
        refused(method, anonymous_game, Some(&alice_token)).await;
        refused(method, anonymous_game, None).await;
        refused(method, Uuid::new_v4(), Some(&alice_token)).await;
    }
    for token in [None, Some("garbage")] {
        assert_eq!(ask(addr, "GET", "/api/shares", token).await.0, 401);
    }
    assert_eq!(shares(addr, &alice_token).await, json!({ "shares": {} }));

    assert_eq!(share(addr, "GET", game, &alice_token).await, None);
    let alices = share(addr, "POST", game, &alice_token).await.unwrap();
    for method in ["POST", "GET"] {
        let again = share(addr, method, game, &alice_token).await.unwrap();
        assert_eq!(again, alices);
    }
    assert_eq!(share(addr, "GET", game, &guest_token).await, None);
    let guests = share(addr, "POST", game, &guest_token).await.unwrap();
    assert_ne!(guests, alices);
    assert!(!alices.contains(&game.to_string()));
    for (token, link) in [(&alice_token, &alices), (&guest_token, &guests)] {
        let expected = json!({ "shares": { game.to_string(): link } });
        assert_eq!(shares(addr, token).await, expected);
    }
    assert_eq!(shares(addr, &stranger).await, json!({ "shares": {} }));

    let everyone = ["Alice", "Guest-Gwendolyn", "Zebulon"];
    let bot = bot_name.as_str();
    for (link, seat, names) in [
        (&alices, 0, ["Alice", "Player 2", "Player 3", bot]),
        (&guests, 1, ["Player 1", "Guest-Gwendolyn", "Player 3", bot]),
    ] {
        let (status, headers, text) = ask(addr, "GET", &format!("/api{link}"), None).await;
        assert_eq!(status, 200);
        for (name, value) in game_accounts::share::SHARED_HEADERS {
            assert_eq!(headers[name], value);
        }
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["shared_by"], seat);
        for (i, name) in names.iter().enumerate() {
            assert_eq!(body["seats"][i]["display_name"], *name);
        }
        assert_eq!(body["seats"][3]["bot_strategy"], "Greedy");
        assert_eq!(body["history"]["rules_name"], "PlayOut+Grudges3");
        assert!(body["history"]["turns"].as_array().unwrap().len() > 20);

        let mut secrets = vec![code.clone(), game.to_string(), game.simple().to_string()];
        secrets.extend(sessions.clone());
        let bots = env.accounts.client.bots().await.unwrap();
        let ids = bots.iter().map(|b| b.account_id);
        secrets.extend(ids.chain([alice.id, guest.id]).map(|id| id.to_string()));
        let others = everyone.iter().filter(|name| **name != names[seat]);
        secrets.extend(others.map(|name| name.to_string()));
        secrets.push("account".into());
        for secret in secrets {
            assert!(!text.contains(&secret), "{secret} is in the public copy");
        }
    }

    // Stopping one leaves the other, and the old link never comes back.
    assert_eq!(share(addr, "DELETE", game, &alice_token).await, None);
    assert_eq!(share(addr, "GET", game, &alice_token).await, None);
    assert_eq!(shares(addr, &alice_token).await, json!({ "shares": {} }));
    let status = async |link: &str| ask(addr, "GET", &format!("/api{link}"), None).await.0;
    assert_eq!((status(&alices).await, status(&guests).await), (404, 200));
    let renewed = share(addr, "POST", game, &alice_token).await.unwrap();
    assert_ne!(renewed, alices);
    assert_eq!((status(&alices).await, status(&renewed).await), (404, 200));
    let (dead, headers, text) = ask(addr, "GET", &format!("/api{alices}"), None).await;
    let unknown = format!("/api/shared/{}", "0".repeat(40));
    let unknown = ask(addr, "GET", &unknown, None).await;
    assert_eq!((dead, text), (unknown.0, unknown.2));
    for (name, value) in game_accounts::share::SHARED_HEADERS {
        assert_eq!(headers[name], value, "also when it does not work");
    }
    assert_eq!(status(&format!("/shared/{game}")).await, 404);
    assert_eq!(status("/unknown").await, 404);

    // While tokens can't be checked, nobody is told the game doesn't exist, and
    // links go on working. Alice deleting her account ends hers.
    env.accounts.client.verifier().require_snapshot().unwrap();
    assert_eq!((status(&renewed).await, status(&guests).await), (200, 200));
    let path = format!("/api/replays/{game}/share");
    for path in [path.as_str(), "/api/shares"] {
        assert_eq!(ask(addr, "GET", path, Some(&alice_token)).await.0, 503);
    }
    let apply = |event| {
        let envelope = EventEnvelope { seq: 0, event };
        env.accounts.client.apply_event(envelope, unix_now())
    };
    let snapshot = AccountsEvent::Snapshot {
        revoked_sids: vec![],
        suspended_accounts: vec![],
        keys: env.fake.issuer.jwks(),
    };
    apply(snapshot).await.unwrap();
    let account_id = alice.id;
    apply(AccountsEvent::Suspended { account_id })
        .await
        .unwrap();
    assert_eq!((status(&renewed).await, status(&guests).await), (404, 200));
}

/// A game against the computer that was sent to the player's history is on the
/// server like any other. The bots' names are the only others in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_game_in_the_history_can_be_shared() {
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let client_id = Uuid::new_v4();
    let body = local_game_body(client_id, 42);
    let (_, stored) = post_local(&http, addr, Some(&token), &body).await;
    let game: Uuid = stored["local_ref"].as_str().unwrap().parse().unwrap();
    let link = share(addr, "POST", game, &token).await.unwrap();
    let (status, _, text) = ask(addr, "GET", &format!("/api{link}"), None).await;
    assert_eq!(status, 200);
    let copy: Value = serde_json::from_str(&text).unwrap();
    let seat = |i: usize| {
        (
            &copy["seats"][i]["display_name"],
            &copy["seats"][i]["symbol"],
        )
    };
    assert_eq!(seat(0), (&json!("Alice"), &json!("Red")));
    assert_eq!(seat(1), (&json!("Mia"), &json!("Yellow")));
    assert_eq!(seat(2), (&json!("Leo"), &json!("Green")));
    for secret in [client_id.to_string(), game.to_string(), "wasm-test".into()] {
        assert!(!text.contains(&secret));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_replay_is_not_shared_but_its_link_can_be_stopped() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let alice = env.accounts.verify(&token).unwrap();
    let room = table(&lobby, "Standard", &[("x", Some(&alice))]).await;
    let game = local_ref_of(&room).await;
    play_out(&room).await;
    let (_state, addr) = spawn_state(lobby).await;
    let link = share(addr, "POST", game, &token).await.unwrap();

    let db = rusqlite::Connection::open(env.dir.path().join("game.db")).unwrap();
    db.execute("UPDATE game_replays SET bundle = CAST('{}' AS BLOB)", [])
        .unwrap();
    let (status, headers, text) = ask(addr, "GET", &format!("/api{link}"), None).await;
    assert_eq!(status, 422);
    assert_eq!(headers["cache-control"], "no-store");
    assert!(text.contains("another version"));
    assert_eq!(share(addr, "GET", game, &token).await, Some(link));
    assert_eq!(share(addr, "DELETE", game, &token).await, None);
    let path = format!("/api/replays/{game}/share");
    for method in ["GET", "POST"] {
        assert_eq!(ask(addr, method, &path, Some(&token)).await.0, 404);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_accounts_shares_nothing() {
    let lobby = Lobby::with_store(10, Arc::new(Store::open_in_memory().unwrap()));
    let (_state, addr) = spawn_state(lobby).await;
    let game = format!("/api/replays/{}/share", Uuid::new_v4());
    let link = format!("/api/shared/{}", "0".repeat(40));
    for path in ["/api/shares", &game, &link] {
        assert_eq!(ask(addr, "GET", path, Some("token")).await.0, 404);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_links_are_rate_limited() {
    use sorry_server::limits::{MAX_SHARED_VIEWS, MAX_SHARES};
    let env = Env::new().await;
    let (_state, addr) = spawn_state(env.lobby()).await;
    let http = reqwest::Client::new();
    let view = format!("/api/shared/{}", "0".repeat(40));
    let change = format!("/api/replays/{}/share", Uuid::new_v4());
    for (method, path, limit) in [
        ("GET", view, MAX_SHARED_VIEWS),
        ("POST", change, MAX_SHARES),
    ] {
        let from = async |ip: &str| {
            let req = http.request(method.parse().unwrap(), format!("http://{addr}{path}"));
            let res = req.header("x-forwarded-for", ip).send().await.unwrap();
            res.status().as_u16()
        };
        for _ in 0..limit {
            assert_eq!(from("8.8.8.8").await, 404);
        }
        assert_eq!(from("8.8.8.8").await, 429);
        assert_eq!(from("9.9.9.9").await, 404);
    }
}

// ---------------------------------------------------------------------------
// One worker thread, as in a small container. The accounts client writes to the
// same file, in transactions that need that worker between their statements, so
// no save may keep it while it waits for one of them.
// ---------------------------------------------------------------------------

/// Well under SQLite's five seconds of patience, and far over what a save takes.
const PROMPT: Duration = Duration::from_secs(2);

/// Run `save` on the worker while the accounts client is halfway through a
/// write, which does `meanwhile` before it ends.
async fn during_a_write<T: Send + 'static>(
    env: &Env,
    what: &str,
    meanwhile: impl FnOnce() + Send + 'static,
    save: impl Future<Output = T> + Send + 'static,
) -> T {
    let (held, holding) = tokio::sync::oneshot::channel();
    let accounts = env.accounts.client.store().clone();
    let write = tokio::spawn(async move {
        let mut tx = accounts.begin().await.unwrap();
        held.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        meanwhile();
        tx.cache_put("one_worker", &1).await.unwrap();
        tx.commit().await.unwrap();
    });
    let save = tokio::spawn(async move {
        holding.await.unwrap();
        let start = std::time::Instant::now();
        (save.await, start.elapsed())
    });
    let (saved, took) = save.await.unwrap();
    write.await.unwrap();
    assert!(took < PROMPT, "{what} took {took:?}");
    saved
}

/// Every stored action is the one the room played, in the same order.
async fn assert_saved_in_order(room: &SharedRoom) {
    let g = room.lock().await;
    let store = g.store.as_ref().unwrap();
    let saved = store.actions(g.local_ref.as_ref().unwrap()).unwrap();
    assert_eq!(saved.len(), g.action_log.len());
    for (i, (row, action)) in saved.iter().zip(&g.action_log).enumerate() {
        assert_eq!(row.idx, i as u64);
        assert_eq!(row.action_json, serde_json::to_string(action).unwrap());
    }
}

/// Play until a bot is up, or a person.
async fn until_bot(room: &SharedRoom, bot: bool) {
    while room.lock().await.is_current_player_bot() != bot {
        assert!(step(room).await, "game ended first");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_starts_a_game_while_accounts_writes() {
    let env = Env::new().await;
    let lobby = Arc::new(env.lobby());
    let l = lobby.clone();
    let start = async move { table(&l, "Standard", &[("Ann", None)]).await };
    let room = during_a_write(&env, "a new game", || (), start).await;
    let local_ref = local_ref_of(&room).await.to_string();
    let status = lobby.store.status(&local_ref).unwrap();
    assert_eq!(status.as_deref(), Some("active"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_saves_moves_while_accounts_writes() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let room = table(&lobby, "Standard", &[("Ann", None)]).await;
    for (what, bot) in [("a move", false), ("a bot's move", true)] {
        until_bot(&room, bot).await;
        let before = room.lock().await.action_log.len();
        let r = room.clone();
        let save = async move { step(&r).await };
        assert!(during_a_write(&env, what, || (), save).await);
        assert_eq!(room.lock().await.action_log.len(), before + 1);
        assert_saved_in_order(&room).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_records_a_forfeit_while_accounts_writes() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let (room, _) = start_rated(&env, &lobby).await;
    to_alices_turn(&room).await;
    env.accounts.override_penalties_allowed(Some(true));
    {
        let mut g = room.lock().await;
        g.forfeit_grace = Duration::ZERO;
        g.players[0].connected = false;
        g.players[0].disconnected_at = Some(std::time::Instant::now());
    }
    let r = room.clone();
    let forfeit = async move { r.lock().await.forfeit_if_due() };
    let forfeited = during_a_write(&env, "a forfeit", || (), forfeit).await;
    assert_eq!(forfeited, Ok(Some(0)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_closes_an_empty_room_while_accounts_writes() {
    let env = Env::new().await;
    let lobby = Arc::new(env.lobby());
    let room = table(&lobby, "Standard", &[("Ann", None)]).await;
    let local_ref = local_ref_of(&room).await.to_string();
    let code = room.lock().await.code.clone();
    // Opening or closing a room locks part of the list of rooms.
    let l = lobby.clone();
    let change_rooms = move || drop(l.rooms.get_mut(&code));
    let l = lobby.clone();
    let reap = async move { l.cleanup_stale_rooms(Duration::ZERO, Duration::ZERO) };
    during_a_write(&env, "closing a room", change_rooms, reap).await;
    assert!(lobby.rooms.is_empty());
    let status = lobby.store.status(&local_ref).unwrap();
    assert_eq!(status.as_deref(), Some("abandoned"));
}

/// An upload waits on a thread of its own, but holds the connection meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_saves_a_move_behind_an_upload_while_accounts_writes() {
    use sorry_server::local_history::{self, LocalSubmission, StoreOutcome};
    let env = Env::new().await;
    let lobby = env.lobby();
    let token = env.fake.issuer.issue(&env.claims("Alice"));
    let alice = env.accounts.verify(&token).unwrap();
    let id = Uuid::new_v4();
    let sub: LocalSubmission = serde_json::from_value(local_game_body(id, 42)).unwrap();
    let game = local_history::local_ref(alice.id, id);
    let verified =
        local_history::verify(&sub, &alice, Some(&env.accounts), game, unix_now()).unwrap();
    let room = table(&lobby, "Standard", &[("Ann", None)]).await;
    until_bot(&room, false).await;
    let (r, store) = (room.clone(), lobby.store.clone());
    let both = async move {
        let upload = tokio::task::spawn_blocking(move || {
            local_history::store(&store, &verified, alice.id, "sha").unwrap()
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(step(&r).await);
        upload.await.unwrap()
    };
    let stored = during_a_write(&env, "a move behind an upload", || (), both).await;
    assert!(matches!(stored, StoreOutcome::Stored));
    assert_saved_in_order(&room).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_restarts_and_quiesces_while_accounts_writes() {
    let env = Env::new().await;
    let lobby = env.lobby();
    let kept = table(&lobby, "Standard", &[("Ann", None)]).await;
    let lost = table(&lobby, "Standard", &[("Ben", None)]).await;
    for _ in 0..5 {
        assert!(step(&kept).await);
    }
    let log = kept.lock().await.action_log.clone();
    // This one can't come back, and that is written down.
    let db = rusqlite::Connection::open(env.dir.path().join("game.db")).unwrap();
    db.execute(
        "UPDATE game_rooms SET config = '{}' WHERE local_ref = ?1",
        [local_ref_of(&lost).await.to_string()],
    )
    .unwrap();
    drop(lobby);

    let lobby = Arc::new(env.lobby());
    let l = lobby.clone();
    let restart = async move { resume::restore_rooms(&l) };
    let restored = during_a_write(&env, "a restart", || (), restart).await;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].lock().await.action_log, log);

    let state = Arc::new(AppStateInner::new(env.lobby()));
    let quiesce = async move { sorry_server::admin::quiesce(&state, Duration::from_secs(5)).await };
    during_a_write(&env, "a quiesce", || (), quiesce).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn one_worker_voids_a_match_while_accounts_writes() {
    use sorry_server::store::LedgerStage;
    let env = Env::new().await;
    let lobby = env.lobby();
    let (_, local_ref) = start_rated(&env, &lobby).await;
    let store = lobby.store.clone();
    let void = async move {
        let stage = LedgerStage::Terminal(Terminal::Abandon {
            reason: game_accounts::protocol::AbandonReason::NoContest,
        });
        store.stage_ledger_only(&local_ref.to_string(), &[stage])
    };
    let voided = during_a_write(&env, "voiding a match", || (), void).await;
    voided.unwrap();
}
