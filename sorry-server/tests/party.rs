//! Party links: `POST /api/party/{party_id}` puts everyone in one room.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde_json::{Value, json};
use sorry_server::lobby::{Lobby, PartySeat, UPDATING};
use sorry_server::messages::PlayerSlotType;
use sorry_server::room::RoomPhase;
use sorry_server::store::Store;
use sorry_server::{AppStateInner, build_app, resume};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use uuid::Uuid;

async fn serve(lobby: Lobby) -> SocketAddr {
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
    addr
}

async fn open(addr: SocketAddr, party: &str, body: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("http://{addr}/api/party/{party}"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn first_open_creates_a_room_and_the_second_joins_it() {
    let addr = serve(Lobby::new(10)).await;
    let party = Uuid::new_v4().to_string();
    let info_url = format!("http://{addr}/api/party/{party}");
    assert_eq!(reqwest::get(&info_url).await.unwrap().status(), 404);

    let mom: Value = open(addr, &party, json!({ "player_name": "Mom" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(mom["created"], true);
    assert_eq!(mom["player_index"], 0);

    let dad: Value = open(addr, &party, json!({ "player_name": "Dad" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(dad["created"], false);
    assert_eq!(dad["player_index"], 1);
    assert_eq!(dad["room_code"], mom["room_code"]);
    assert_ne!(dad["session_token"], mom["session_token"]);

    let info: Value = reqwest::get(&info_url).await.unwrap().json().await.unwrap();
    assert_eq!(info["room_code"], mom["room_code"]);
    assert_eq!(info["num_players"], 4);
    assert_eq!(info["rules"], "Standard");
    assert_eq!(info["players_joined"], 2);
}

#[tokio::test]
async fn rejects_an_id_that_is_not_a_uuid() {
    let addr = serve(Lobby::new(10)).await;
    let res = open(addr, "not-a-uuid", json!({ "player_name": "Mom" })).await;
    assert_eq!(res.status(), 400);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_opens_share_one_room() {
    for _ in 0..50 {
        let lobby = Arc::new(Lobby::new(10));
        let party = Uuid::new_v4();
        let barrier = Arc::new(tokio::sync::Barrier::new(4));
        let opens = (0..4).map(|i| {
            let (lobby, barrier) = (lobby.clone(), barrier.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                lobby
                    .join_party(party, format!("P{i}"), None, None)
                    .await
                    .unwrap()
            })
        });
        let seats: Vec<_> = futures::future::join_all(opens)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();

        assert_eq!(lobby.rooms.len(), 1);
        assert_eq!(seats.iter().filter(|s| s.created).count(), 1);
        assert!(seats.iter().all(|s| s.code == seats[0].code));
        let mut taken: Vec<_> = seats.iter().map(|s| s.player_index).collect();
        taken.sort();
        assert_eq!(taken, [0, 1, 2, 3]);
    }
}

#[tokio::test]
async fn held_session_returns_to_its_seat() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let first = lobby
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    let token = first.token.to_string();

    let again = lobby
        .join_party(party, "Mom".into(), Some(&token), None)
        .await
        .unwrap();
    assert_eq!(again.token.to_string(), token);
    assert_eq!(again.player_index, 0);
    assert!(!again.created);

    // A session from some other room is not a seat here.
    let (_, other, _) = lobby.create_room("Mom".into(), 2, None, None).unwrap();
    let joined = lobby
        .join_party(party, "Dad".into(), Some(other.as_str()), None)
        .await
        .unwrap();
    assert_eq!(joined.player_index, 1);
}

#[tokio::test]
async fn full_or_started_room_gives_the_normal_join_error() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let mut code = String::new();
    for i in 0..4 {
        code = lobby
            .join_party(party, format!("P{i}"), None, None)
            .await
            .unwrap()
            .code;
    }
    let err = lobby
        .join_party(party, "Late".into(), None, None)
        .await
        .unwrap_err();
    assert!(err.contains("full"), "got: {err}");

    let room = lobby.get_room(&code).unwrap();
    room.lock().await.start_game().unwrap();
    let err = lobby
        .join_party(party, "Late".into(), None, None)
        .await
        .unwrap_err();
    assert!(err.contains("already started"), "got: {err}");
    assert_eq!(lobby.rooms.len(), 1);
}

#[tokio::test]
async fn two_people_can_play_with_bots_in_the_other_seats() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    lobby
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    let seat = lobby
        .join_party(party, "Dad".into(), None, None)
        .await
        .unwrap();

    let room = lobby.get_room(&seat.code).unwrap();
    let mut room = room.lock().await;
    assert!(room.start_game().is_err());
    room.configure_slot(2, "Bot:Greedy").unwrap();
    room.configure_slot(3, "Bot:Greedy").unwrap();
    room.start_game().unwrap();
}

#[tokio::test]
async fn link_opens_a_new_room_once_the_old_one_is_gone() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let old = lobby
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    lobby.cleanup_stale_rooms(Duration::ZERO, Duration::ZERO);
    assert!(lobby.parties.is_empty());

    let new = lobby
        .join_party(party, "Mom".into(), Some(old.token.as_str()), None)
        .await
        .unwrap();
    assert!(new.created);
    assert_ne!(new.code, old.code);
}

#[tokio::test]
async fn draining_refuses_new_party_rooms_but_not_joins() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    lobby
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    lobby.set_draining(true);

    let new = lobby
        .join_party(Uuid::new_v4(), "Mom".into(), None, None)
        .await;
    assert_eq!(new.unwrap_err(), UPDATING);
    let joined = lobby.join_party(party, "Dad".into(), None, None).await;
    assert_eq!(joined.unwrap().player_index, 1);
}

#[tokio::test]
async fn link_survives_a_restart_with_its_game() {
    let dir = tempfile::tempdir().unwrap();
    let lobby = || Lobby::with_store(10, Arc::new(Store::open_dir(dir.path()).unwrap()));
    let party = Uuid::new_v4();
    let before = lobby();
    let seat = before
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    {
        let room = before.get_room(&seat.code).unwrap();
        let mut room = room.lock().await;
        for slot in 1..4 {
            room.configure_slot(slot, "Bot:Greedy").unwrap();
        }
        room.start_game().unwrap();
    }
    drop(before);

    let after = lobby();
    assert_eq!(resume::restore_rooms(&after).len(), 1);
    let back = after
        .join_party(party, "Mom".into(), Some(seat.token.as_str()), None)
        .await
        .unwrap();
    assert_eq!((back.code.as_str(), back.player_index), (&*seat.code, 0));
    let err = after
        .join_party(party, "Late".into(), None, None)
        .await
        .unwrap_err();
    assert!(err.contains("already started"), "got: {err}");

    let room = after.get_room(&seat.code).unwrap();
    let room = room.lock().await;
    assert_eq!(room.phase, RoomPhase::InGame);
    assert!(matches!(room.players[0].slot_type, PlayerSlotType::Human));
}

fn minutes_ago(minutes: u64) -> Option<Instant> {
    Instant::now().checked_sub(Duration::from_secs(minutes * 60))
}

#[tokio::test]
async fn party_seat_outlasts_a_locked_phone_and_can_be_retaken_after_release() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let host = lobby
        .join_party(party, "Mom".into(), None, None)
        .await
        .unwrap();
    let dad = lobby
        .join_party(party, "Dad".into(), None, None)
        .await
        .unwrap();
    let room = lobby.get_room(&host.code).unwrap();
    {
        let mut room = room.lock().await;
        let grace = room.lobby_seat_grace();
        room.players[1].disconnected_at = minutes_ago(9);
        assert!(room.auto_kick_disconnected(grace).is_empty());
        room.players[1].disconnected_at = minutes_ago(11);
        for (_, token) in room.auto_kick_disconnected(grace) {
            lobby.sessions.remove(&token.unwrap());
        }
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    let back = lobby
        .join_party(party, "Dad".into(), Some(dad.token.as_str()), None)
        .await
        .unwrap();
    assert_eq!((back.code, back.player_index), (dad.code, 1));
    assert_ne!(back.token, dad.token);
    assert_eq!(room.lock().await.players[1].name, "Dad");
}

#[tokio::test]
async fn normal_rooms_keep_the_short_grace() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 2, None, None).unwrap();
    let room = lobby.get_room(&code).unwrap();
    assert_eq!(
        room.lock().await.lobby_seat_grace(),
        Duration::from_secs(60)
    );
}

#[tokio::test]
async fn host_can_replace_an_absent_party_player_and_start() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let mut code = String::new();
    for name in ["Mom", "Dad"] {
        let seat = lobby.join_party(party, name.into(), None, None).await;
        code = seat.unwrap().code;
    }
    let room = lobby.get_room(&code).unwrap();
    let mut room = room.lock().await;
    room.players[1].disconnected_at = minutes_ago(1);
    room.kick_player(1).unwrap();
    for slot in 1..4 {
        room.configure_slot(slot, "Bot:Greedy").unwrap();
    }
    room.start_game().unwrap();
}

#[tokio::test]
async fn returning_player_becomes_host_when_the_party_host_is_away() {
    let lobby = Lobby::new(10);
    let party = Uuid::new_v4();
    let mut seats = Vec::new();
    for name in ["Mom", "Dad"] {
        let seat = lobby.join_party(party, name.into(), None, None).await;
        seats.push(seat.unwrap());
    }
    let room = lobby.get_room(&seats[0].code).unwrap();
    for player in &mut room.lock().await.players[..2] {
        player.disconnected_at = minutes_ago(1);
    }
    let addr = serve(lobby).await;

    let url = |seat: &PartySeat| {
        format!(
            "ws://{addr}/api/rooms/{}/ws?token={}",
            seat.code, seat.token
        )
    };
    let (mut dad, _) = connect_async(url(&seats[1])).await.unwrap();
    let state = next_json(&mut dad).await;
    assert_eq!(state["type"], "RoomState");
    assert_eq!(state["state"]["creator"], 1);

    // The host sees people come and go without reloading.
    let (mom, _) = connect_async(url(&seats[0])).await.unwrap();
    while next_json(&mut dad).await["state"]["players"][0]["connected"] != true {}
    drop(mom);
    while next_json(&mut dad).await["state"]["players"][0]["connected"] != false {}
}

#[tokio::test]
async fn an_old_socket_closing_does_not_mark_a_returned_player_away() {
    let lobby = Lobby::new(10);
    let seat = lobby
        .join_party(Uuid::new_v4(), "Mom".into(), None, None)
        .await
        .unwrap();
    let room = lobby.get_room(&seat.code).unwrap();
    let addr = serve(lobby).await;
    let url = format!(
        "ws://{addr}/api/rooms/{}/ws?token={}",
        seat.code, seat.token
    );
    let (mut old, _) = connect_async(&url).await.unwrap();
    next_json(&mut old).await;
    let (mut new, _) = connect_async(&url).await.unwrap();
    next_json(&mut new).await;

    drop(old);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(room.lock().await.players[0].connected);
    drop(new);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!room.lock().await.players[0].connected);
}

async fn next_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("ws message timeout")
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
