use sorry_core::{review::review, *};

fn game(hand: usize, sides: Vec<u8>, play_out: bool) -> GameHistory {
    let players: Vec<Box<dyn Strategy>> = (0..sides.len())
        .map(|i| -> Box<dyn Strategy> {
            if i == 0 {
                Box::new(GreedyStrategy)
            } else {
                Box::new(RandomStrategy)
            }
        })
        .collect();
    let rules = StandardRules::with_seat_sides(sides, play_out).with_hand_size(hand);
    Game::new(Box::new(rules), players, 3210)
        .unwrap()
        .play()
        .unwrap()
}

#[test]
fn comparisons_follow_the_frozen_policy_at_every_qualified_table() {
    for sides in [vec![1, 3], vec![0, 2, 3], vec![0, 1, 2, 3]] {
        let n = sides.len();
        if strategies::validate_table("Grandmaster", n, "Standard").is_err() {
            assert!(
                review(&game(0, sides.clone(), false), Some(sides))
                    .unwrap()
                    .iter()
                    .flat_map(|r| &r.choices)
                    .all(|c| c.grandmaster.is_none())
            );
            continue;
        }
        let players = (0..n)
            .map(|_| Box::new(GrandmasterStrategy) as Box<dyn Strategy>)
            .collect();
        let rules = StandardRules::with_seat_sides(sides.clone(), false);
        let h = Game::new(Box::new(rules), players, 343)
            .unwrap()
            .play()
            .unwrap();
        let reports = review(&h, Some(sides)).unwrap();
        for r in reports {
            assert!(!r.choices.is_empty());
            for c in r.choices {
                let comparison = c.grandmaster.unwrap();
                assert!(comparison.matched);
                assert_eq!(comparison.play, c.played.play);
            }
        }
    }
}

#[test]
fn comparison_ignores_hidden_order_seed_and_player_identity() {
    let mut h = game(0, vec![0, 1], false);
    let reports = review(&h, None).unwrap();
    let mut differences = 0;
    for c in reports.iter().flat_map(|r| &r.choices) {
        let comparison = c.grandmaster.as_ref().unwrap();
        assert_eq!(comparison.matched, comparison.play == c.played.play);
        differences += usize::from(!comparison.matched);
    }
    assert!(differences > 0);
    h.seed = u64::MAX;
    h.strategy_names.reverse();
    h.initial_deck_order.reverse();
    assert_eq!(
        serde_json::to_value(reports).unwrap(),
        serde_json::to_value(review(&h, None).unwrap()).unwrap()
    );
}

#[test]
fn live_views_only_include_own_report_at_completion() {
    for hand in [0, 3] {
        check_live_review(hand);
    }
}

fn check_live_review(hand: usize) {
    let mut game =
        InteractiveGame::new(Box::new(StandardRules::new().with_hand_size(hand)), 2, 53).unwrap();
    while !game.is_over() {
        assert!(game.get_player_view(PlayerId(0)).review.is_none());
        let action = game.get_bot_action(&GreedyStrategy).unwrap();
        game.apply_action(action).unwrap();
    }
    assert!(game.get_observer_view().review.is_none());
    let reviews = review(game.history(), None).unwrap();
    for (i, expected) in reviews.iter().enumerate() {
        let own = game.get_player_view(PlayerId(i as u8)).review.unwrap();
        assert!(!own.choices.is_empty());
        assert!(
            own.choices
                .iter()
                .all(|c| c.grandmaster.is_some() == (hand == 0))
        );
        assert_eq!(
            serde_json::to_value(own).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}

#[test]
fn choices_link_to_actual_plays_including_extra_turns() {
    for hand in 0..=5 {
        let h = game(hand, vec![0, 2], hand % 2 == 0);
        let reviews = review(&h, Some(vec![0, 2])).unwrap();
        let plays: Vec<_> = h
            .turns
            .iter()
            .flat_map(|t| {
                t.actions
                    .iter()
                    .filter_map(|a| matches!(a, Action::Play { .. }).then_some((t.player, a)))
            })
            .collect();
        assert_eq!(reviews.iter().map(|r| r.draws).sum::<usize>(), plays.len());
        let mut good = false;
        let mut bad = false;
        for (seat, r) in reviews.iter().enumerate() {
            assert!(r.expected > 0.0 && r.expected <= r.draws as f64);
            for c in &r.choices {
                assert!(c.grandmaster.is_none());
                assert_eq!(plays[c.index], (PlayerId(seat as u8), &c.played.play));
                assert_ne!(c.played.play, c.alternative.play);
                good |= c.best;
                bad |= !c.best;
            }
        }
        assert!(good && bad);
        assert!(reviews.iter().any(|r| r.elo.is_some()));
    }
}

#[test]
fn ignores_unseen_order_seed_and_labels_and_rejects_partial_games() {
    let mut h = game(3, vec![0, 1, 2, 3], true);
    let expected = serde_json::to_value(review(&h, None).unwrap()).unwrap();
    h.seed = 0;
    h.strategy_names.reverse();
    let undealt = h.initial_deck_order.len() - 12;
    h.initial_deck_order[..undealt].reverse();
    assert_eq!(
        expected,
        serde_json::to_value(review(&h, None).unwrap()).unwrap()
    );
    h.truncated = true;
    assert!(review(&h, None).is_none());
    h.truncated = false;
    h.turns.truncate(2);
    assert!(review(&h, None).is_none());
}

#[test]
fn held_out_greedy_scores_above_random_and_abstains_on_short_samples() {
    let mut sums = [0; 2];
    let mut counts = [0; 2];
    for seed in 400..420 {
        let h = Game::new(
            Box::new(StandardRules::new()),
            vec![Box::new(GreedyStrategy), Box::new(RandomStrategy)],
            seed,
        )
        .unwrap()
        .play()
        .unwrap();
        for (i, r) in review(&h, None).unwrap().iter().enumerate() {
            if r.choices.len() < 12 {
                assert!(r.elo.is_none());
            }
            if let Some([rating, low, high]) = r.elo {
                assert!(low < rating && high > rating);
                sums[i] += rating;
                counts[i] += 1;
            }
        }
    }
    assert!(counts.iter().all(|&n| n >= 10));
    assert!(sums[0] / counts[0] > sums[1] / counts[1] + 100);
}
