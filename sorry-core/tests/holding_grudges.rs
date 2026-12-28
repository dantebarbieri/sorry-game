//! Holding Grudges: players hold a hand, draw into it and choose what to play.

use rand::SeedableRng;
use rand::rngs::StdRng;
use sorry_core::{
    Action, ActionNeeded, Card, Game, GreedyStrategy, InteractiveGame, LoserStrategy, Move,
    NotSorryStrategy, PlayerAction, PlayerId, RandomStrategy, ReverseStrategy, SidekickStrategy,
    StandardRules, Strategy, StrategyView, SurvivorStrategy, TeleporterStrategy,
};

fn rules(name: &str) -> Box<StandardRules> {
    Box::new(StandardRules::from_name(name, None).unwrap())
}

fn strategies() -> Vec<Box<dyn Strategy>> {
    vec![
        Box::new(RandomStrategy),
        Box::new(GreedyStrategy),
        Box::new(NotSorryStrategy),
        Box::new(SurvivorStrategy),
        Box::new(ReverseStrategy),
        Box::new(TeleporterStrategy),
        Box::new(SidekickStrategy),
        Box::new(LoserStrategy),
    ]
}

#[test]
fn every_strategy_plays_every_hand_size() {
    for size in 1..=5 {
        for base in ["Standard", "PlayOut"] {
            for lineup in 0..2 {
                let bots: Vec<_> = strategies().into_iter().skip(lineup * 4).take(4).collect();
                let history = Game::new(rules(&format!("{base}+Grudges{size}")), bots, 7)
                    .unwrap()
                    .play()
                    .unwrap();
                assert!(!history.truncated, "{base} {size}");
            }
        }
    }
}

#[test]
fn hands_refill_and_a_two_repeats_the_turn() {
    let mut game = InteractiveGame::new(rules("Standard+Grudges3"), 4, 11).unwrap();
    let bots = strategies();
    let mut repeats = 0;
    while !game.is_over() {
        let state = game.get_full_state();
        let current = state.current_player.0 as usize;
        for (p, hand) in state.hands.iter().enumerate() {
            let choosing = matches!(state.action_needed, ActionNeeded::ChooseCard { .. });
            assert_eq!(hand.len(), if p == current && choosing { 4 } else { 3 });
        }
        let action = game.get_bot_action(&*bots[current]).unwrap();
        game.apply_action(action).unwrap();
    }
    for turn in &game.history().turns {
        for pair in turn.actions.windows(2) {
            if let Action::Play { card, .. } = &pair[0] {
                assert_eq!(*card, Card::Two);
                assert_eq!(pair[1], Action::ExtraTurnGranted);
                repeats += 1;
            }
        }
    }
    assert!(repeats > 0);
}

#[test]
fn interactive_game_matches_the_simulator() {
    let name = "PlayOut+Grudges4";
    let bots = || strategies().into_iter().skip(1).take(4).collect::<Vec<_>>();
    let simulated = Game::new(rules(name), bots(), 99).unwrap().play().unwrap();
    let names = bots().iter().map(|b| b.name().to_string()).collect();
    let mut game = InteractiveGame::new_with_strategy_names(rules(name), names, 99).unwrap();
    let bots = bots();
    while !game.is_over() {
        let action = game
            .get_bot_action(&*bots[game.current_player().0 as usize])
            .unwrap();
        game.apply_action(action).unwrap();
    }
    assert_eq!(game.history(), &simulated);
}

#[test]
fn a_useless_card_may_be_chosen_over_a_playable_one() {
    // Every pawn is in Start, so only a 1 or 2 can move.
    let (mut game, playable) = (0..)
        .find_map(|seed| {
            let game = InteractiveGame::new(rules("Standard+Grudges3"), 2, seed).unwrap();
            match game.action_needed() {
                ActionNeeded::ChooseCard {
                    playable_card_indices,
                    ..
                } if playable_card_indices.len() == 1 => {
                    let playable = playable_card_indices[0];
                    Some((game, playable))
                }
                _ => None,
            }
        })
        .unwrap();
    let useless = (playable + 1) % 4;
    game.apply_action(PlayerAction::ChooseCard {
        hand_index: useless,
    })
    .unwrap();
    let ActionNeeded::ChooseMove { legal_moves, .. } = game.action_needed() else {
        panic!("expected a move choice");
    };
    assert_eq!(legal_moves, &[Move::Pass]);
}

#[test]
fn a_chosen_card_that_can_move_must_move() {
    let mut game = (0..)
        .find_map(|seed| {
            let mut game = InteractiveGame::new(rules("Standard+Grudges3"), 2, seed).unwrap();
            let ActionNeeded::ChooseCard {
                playable_card_indices,
                ..
            } = game.action_needed()
            else {
                return None;
            };
            let hand_index = *playable_card_indices.first()?;
            game.apply_action(PlayerAction::ChooseCard { hand_index })
                .unwrap();
            Some(game)
        })
        .unwrap();
    assert!(
        game.apply_action(PlayerAction::PlayMove { mv: Move::Pass })
            .is_err()
    );
}

#[test]
fn opponents_cannot_see_a_hand_or_what_it_can_do() {
    let game = InteractiveGame::new(rules("Standard+Grudges3"), 2, 5).unwrap();
    let current = game.current_player();
    let other = PlayerId(1 - current.0);
    for view in [game.get_player_view(other), game.get_observer_view()] {
        assert!(view.hands[current.0 as usize].is_none());
        let ActionNeeded::ChooseCard {
            hand,
            playable_card_indices,
            ..
        } = &view.action_needed
        else {
            panic!("expected a card choice");
        };
        assert!(hand.is_empty() && playable_card_indices.is_empty());
    }
    assert_eq!(
        game.get_player_view(current).hands[current.0 as usize]
            .as_ref()
            .unwrap()
            .len(),
        4
    );
}

fn view(hand: &[Card]) -> StrategyView {
    let game = InteractiveGame::new(rules("Standard+Grudges3"), 2, 5).unwrap();
    StrategyView {
        my_player: PlayerId(0),
        num_players: 2,
        hand: hand.to_vec(),
        drawn_card: None,
        pawn_positions: game.get_full_state().pawn_positions,
        discard: Vec::new(),
        deck_remaining: 30,
        current_player_turn: PlayerId(0),
        last_bump_victim: None,
    }
}

#[test]
fn bots_play_a_useful_card_and_discard_the_least_useful() {
    let rules = rules("Standard+Grudges3");
    let mut rng = StdRng::seed_from_u64(1);
    let start = view(&[Card::Twelve, Card::Sorry, Card::One, Card::Five]);
    assert_eq!(GreedyStrategy.choose_card(&start, &*rules, &mut rng), 2);
    let stuck = view(&[Card::Sorry, Card::Five, Card::Twelve, Card::Eleven]);
    assert_eq!(GreedyStrategy.choose_card(&stuck, &*rules, &mut rng), 2);
}
