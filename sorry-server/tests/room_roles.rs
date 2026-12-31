use sorry_server::lobby::Lobby;
use sorry_server::messages::PlayerSlotType;

#[tokio::test]
async fn take_slot_moves_human_and_empties_origin() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 4, None, None).unwrap();
    lobby.join_room(&code, "Bob".into(), None).await.unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    // Bob is in slot 1; move to slot 3 (Empty).
    guard.take_slot(1, 3).expect("take_slot");

    assert!(matches!(guard.players[1].slot_type, PlayerSlotType::Empty));
    assert!(matches!(guard.players[3].slot_type, PlayerSlotType::Human));
    assert_eq!(guard.players[3].name, "Bob");
}

#[tokio::test]
async fn take_slot_rejects_occupied_target() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 2, None, None).unwrap();
    lobby.join_room(&code, "Bob".into(), None).await.unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    // Alice in 0, Bob in 1. Bob tries to take Alice's slot.
    let err = guard.take_slot(1, 0).unwrap_err();
    assert!(err.contains("taken"), "got: {err}");
}

#[tokio::test]
async fn take_slot_updates_creator() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 4, None, None).unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    assert_eq!(guard.creator, 0);
    guard.take_slot(0, 2).expect("take_slot");
    assert_eq!(guard.creator, 2);
}

#[tokio::test]
async fn become_spectator_empties_slot_and_enlists() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 4, None, None).unwrap();
    lobby.join_room(&code, "Bob".into(), None).await.unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    guard.become_spectator(1).expect("become_spectator");

    assert!(matches!(guard.players[1].slot_type, PlayerSlotType::Empty));
    assert_eq!(guard.spectators.len(), 1);
    assert_eq!(guard.spectators[0].name, "Bob");
}

#[tokio::test]
async fn spectator_take_slot_seats_human() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 4, None, None).unwrap();
    lobby
        .spectate_room(&code, "Cara".into(), None)
        .await
        .unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    assert_eq!(guard.spectators.len(), 1);
    let new_slot = guard.spectator_take_slot(0, 2).expect("take");
    assert_eq!(new_slot, 2);
    assert!(matches!(guard.players[2].slot_type, PlayerSlotType::Human));
    assert_eq!(guard.players[2].name, "Cara");
    assert!(guard.spectators.is_empty());
}

#[tokio::test]
async fn swap_via_spectator_flow() {
    // Scenario from the ask: 4 humans; slot 0 wants to swap with slot 3.
    // Slot 0 → spectator; slot 3 → slot 0; spectator → slot 3.
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("A".into(), 4, None, None).unwrap();
    lobby.join_room(&code, "B".into(), None).await.unwrap();
    lobby.join_room(&code, "C".into(), None).await.unwrap();
    lobby.join_room(&code, "D".into(), None).await.unwrap();

    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;

    // A becomes spectator.
    guard.become_spectator(0).expect("spec");
    // D moves from slot 3 to slot 0.
    guard.take_slot(3, 0).expect("take");
    // Spectator (A) takes slot 3.
    guard.spectator_take_slot(0, 3).expect("spec-take");

    assert_eq!(guard.players[0].name, "D");
    assert_eq!(guard.players[1].name, "B");
    assert_eq!(guard.players[2].name, "C");
    assert_eq!(guard.players[3].name, "A");
    assert!(guard.spectators.is_empty());
}

/// Bots' names by slot; `None` for people and open seats.
fn bot_names(room: &sorry_server::room::Room) -> Vec<Option<&str>> {
    room.players
        .iter()
        .map(|p| matches!(p.slot_type, PlayerSlotType::Bot { .. }).then_some(p.name.as_str()))
        .collect()
}

#[tokio::test]
async fn bots_with_one_strategy_get_different_names_and_keep_them() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("Alice".into(), 4, None, None).unwrap();
    let room = lobby.get_room(&code).unwrap();
    let mut g = room.lock().await;
    for slot in 1..4 {
        g.configure_slot(slot, "Bot:Greedy").unwrap();
    }
    assert_eq!(bot_names(&g), [None, Some("Mia"), Some("Leo"), Some("Zoe")]);

    g.configure_slot(1, "Empty").unwrap();
    g.configure_slot(2, "Bot:Random").unwrap();
    assert_eq!(bot_names(&g), [None, None, Some("Leo"), Some("Zoe")]);
    g.configure_slot(1, "Bot:Greedy").unwrap();

    g.start_game().unwrap();
    while g.phase == sorry_server::room::RoomPhase::InGame {
        if g.is_current_player_bot() {
            g.apply_bot_action().unwrap();
        } else {
            let action = g
                .game
                .as_ref()
                .unwrap()
                .get_bot_action(&sorry_core::GreedyStrategy)
                .unwrap();
            g.apply_human_action(0, action).unwrap();
        }
    }
    g.play_again().unwrap();
    assert_eq!(bot_names(&g), [None, Some("Mia"), Some("Leo"), Some("Zoe")]);
}

#[tokio::test]
async fn bots_never_share_a_persons_name() {
    let lobby = Lobby::new(10);
    let (code, _, _) = lobby.create_room("mia".into(), 4, None, None).unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut g = room.lock().await;
        for slot in 1..4 {
            g.configure_slot(slot, "Bot:Greedy").unwrap();
        }
        assert_eq!(bot_names(&g), [None, Some("Leo"), Some("Zoe"), Some("Max")]);
    }

    // Someone called Zoe takes a bot's seat; only the bot Zoe is renamed.
    lobby.join_room(&code, "ZOE".into(), None).await.unwrap();
    {
        let g = room.lock().await;
        assert_eq!(bot_names(&g), [None, None, Some("Leo"), Some("Max")]);
    }

    // A spectator called Max sits down.
    let (token, idx) = lobby
        .spectate_room(&code, "Max".into(), None)
        .await
        .unwrap();
    let mut g = room.lock().await;
    assert_eq!(g.find_spectator(token.as_str()), Some(idx));
    g.spectator_take_slot(idx, 2).unwrap();
    assert_eq!(bot_names(&g), [None, None, None, Some("Leo")]);
}
