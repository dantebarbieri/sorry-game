//! Action-log replay and crash/resume guarantees (accounts design §8.5).
//!
//! A server persists every applied `PlayerAction` and the resulting
//! `state_hash`. After a restart it rebuilds the game with
//! `InteractiveGame::replay` — which must never consult a strategy — and
//! checks the final hash. These tests pin that the rebuilt game is
//! indistinguishable from the one that never crashed, including across deck
//! reshuffles and with bots that make random choices.

use sorry_core::{
    Action, GameHistory, GreedyStrategy, InteractiveGame, PlayerAction, RULES_REV, RandomStrategy,
    RngMode, Rules, SidekickStrategy, StandardRules, Strategy,
};

fn bots() -> Vec<Box<dyn Strategy>> {
    vec![
        Box::new(RandomStrategy),
        Box::new(GreedyStrategy),
        Box::new(SidekickStrategy),
        Box::new(RandomStrategy),
    ]
}

fn rules(play_out: bool) -> Box<dyn Rules> {
    if play_out {
        Box::new(StandardRules::new_play_out())
    } else {
        Box::new(StandardRules::new())
    }
}

fn names(bots: &[Box<dyn Strategy>]) -> Vec<String> {
    bots.iter().map(|b| b.name().to_string()).collect()
}

/// Drive a bot game to completion, recording (action, state_hash_after).
fn live_run(seed: u64, play_out: bool) -> (Vec<(PlayerAction, String)>, InteractiveGame) {
    let bots = bots();
    let mut game =
        InteractiveGame::new_with_strategy_names(rules(play_out), names(&bots), seed).unwrap();
    let mut log = Vec::new();
    while !game.is_over() {
        let seat = game.current_player().0 as usize;
        let action = game.get_bot_action(bots[seat].as_ref()).unwrap();
        game.apply_action(action.clone()).unwrap();
        log.push((action, game.state_hash()));
    }
    (log, game)
}

fn reshuffle_index(game: &InteractiveGame) -> Option<usize> {
    // Count actions (decisions) up to and including the turn containing
    // the first reshuffle.
    let mut decisions = 0usize;
    for turn in &game.history().turns {
        for a in &turn.actions {
            match a {
                Action::ChooseCard { .. } | Action::Play { .. } => decisions += 1,
                Action::Reshuffle => return Some(decisions),
                _ => {}
            }
        }
    }
    None
}

#[test]
fn new_histories_are_stamped_with_rules_rev_and_split_rng() {
    let (_, game) = live_run(7, false);
    assert_eq!(game.history().rules_rev, RULES_REV);
    assert_eq!(game.history().rng_mode, RngMode::Split);
}

#[test]
fn legacy_history_json_deserializes_as_legacy() {
    let (_, game) = live_run(7, false);
    let mut v = serde_json::to_value(game.history()).unwrap();
    let obj = v.as_object_mut().unwrap();
    obj.remove("rules_rev");
    obj.remove("rng_mode");
    let h: GameHistory = serde_json::from_value(v).unwrap();
    assert_eq!(h.rules_rev, 1);
    assert_eq!(h.rng_mode, RngMode::Legacy);
}

#[test]
fn get_bot_action_is_pure() {
    let bots = bots();
    let game = InteractiveGame::new_with_strategy_names(rules(false), names(&bots), 11).unwrap();
    let before = game.state_hash();
    let a = game.get_bot_action(&RandomStrategy).unwrap();
    let b = game.get_bot_action(&RandomStrategy).unwrap();
    assert_eq!(a, b);
    assert_eq!(before, game.state_hash());
}

#[test]
fn replay_without_strategies_reproduces_live_game() {
    for &play_out in &[false, true] {
        let (log, live) = live_run(2026, play_out);
        let actions: Vec<PlayerAction> = log.iter().map(|(a, _)| a.clone()).collect();
        let replayed =
            InteractiveGame::replay(rules(play_out), names(&bots()), 2026, &actions).unwrap();
        assert_eq!(replayed.state_hash(), live.state_hash());
        assert_eq!(replayed.history(), live.history());
        assert_eq!(replayed.action_count(), actions.len() as u64);
    }
}

/// §8.5 test #6: crash mid-game across a deck reshuffle, resume from the
/// action log, keep playing with the same bots — every subsequent
/// `state_hash` must equal the no-crash run's.
#[test]
fn crash_and_resume_across_reshuffle_reproduces_every_state_hash() {
    let seed = 424_242;
    let (log, live) = live_run(seed, true);
    let reshuffle = reshuffle_index(&live).expect("a 4-player game reshuffles at least once");
    let bots = bots();

    // Crash points: just before, at, and just after the first reshuffle.
    for crash_at in [reshuffle.saturating_sub(1), reshuffle, reshuffle + 1] {
        let prefix: Vec<PlayerAction> = log[..crash_at].iter().map(|(a, _)| a.clone()).collect();
        let mut resumed =
            InteractiveGame::replay(rules(true), names(&bots), seed, &prefix).unwrap();
        if crash_at > 0 {
            assert_eq!(
                resumed.state_hash(),
                log[crash_at - 1].1,
                "resume hash at {crash_at}"
            );
        }
        let mut idx = crash_at;
        while !resumed.is_over() {
            let seat = resumed.current_player().0 as usize;
            let action = resumed.get_bot_action(bots[seat].as_ref()).unwrap();
            assert_eq!(action, log[idx].0, "bot diverged at action {idx}");
            resumed.apply_action(action).unwrap();
            assert_eq!(
                resumed.state_hash(),
                log[idx].1,
                "hash diverged at action {idx}"
            );
            idx += 1;
        }
        assert_eq!(idx, log.len());
        assert_eq!(resumed.history(), live.history());
    }
}

#[test]
fn replay_rejects_a_tampered_log() {
    let (log, _) = live_run(5, false);
    let mut actions: Vec<PlayerAction> = log.iter().map(|(a, _)| a.clone()).collect();
    // Duplicate the first action — it is no longer legal in the new state
    // (or the game diverges); either way the hash must not match.
    actions.insert(1, actions[0].clone());
    match InteractiveGame::replay(rules(false), names(&bots()), 5, &actions) {
        Err(_) => {}
        Ok(g) => assert_ne!(g.state_hash(), log.last().unwrap().1),
    }
}

#[test]
fn replay_bundle_steps_match_live_views() {
    use sorry_core::{ReplayMeta, build_replay_bundle};
    let (log, live) = live_run(99, true);
    let actions: Vec<PlayerAction> = log.iter().map(|(a, _)| a.clone()).collect();
    let meta = ReplayMeta {
        variant: Some("ffa4-playout".into()),
        engine_build: "test".into(),
        config: serde_json::json!({"rules": "PlayOut"}),
        seats: (0..4)
            .map(|i| (format!("P{i}"), None, Some("Random".into())))
            .collect(),
    };
    let bundle = build_replay_bundle(rules(true), names(&bots()), 99, &actions, meta).unwrap();
    assert_eq!(bundle.replay_format, 1);
    assert_eq!(bundle.steps.len(), actions.len());
    assert_eq!(&bundle.history, live.history());
    assert_eq!(
        bundle.header.outcome.placements.len(),
        4,
        "Play Out ranks every seat"
    );
    assert_eq!(bundle.header.seats[0].symbol, "Red");
    let last = &bundle.steps.last().unwrap().view_after;
    assert_eq!(
        serde_json::to_value(last).unwrap(),
        serde_json::to_value(live.get_observer_view()).unwrap()
    );
    // Round-trips through JSON.
    let json = serde_json::to_string(&bundle).unwrap();
    let back: sorry_core::ReplayBundle = serde_json::from_str(&json).unwrap();
    assert_eq!(back.steps.len(), bundle.steps.len());
}
