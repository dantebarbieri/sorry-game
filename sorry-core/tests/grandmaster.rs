use sorry_core::*;
#[test]
fn reproduces_frozen_rl1_on_each_seat_layout() {
    let bot = GrandmasterStrategy;
    let mut digest = 2166136261u32;
    let mut count = 0;
    for side in [1, 2, 3] {
        for seed in 0..64 {
            let rules = StandardRules::from_name("Standard", Some(vec![0, side])).unwrap();
            let mut game = InteractiveGame::new(Box::new(rules), 2, seed).unwrap();
            while !matches!(game.action_needed(), ActionNeeded::GameOver { .. }) {
                let action = game.get_bot_action(&bot).unwrap();
                count += 1;
                for b in serde_json::to_vec(&action).unwrap() {
                    digest = (digest ^ u32::from(b)).wrapping_mul(16777619);
                }
                game.apply_action(action).unwrap();
            }
        }
    }
    assert_eq!((digest, count), (1061194044, 25591));
}
#[test]
fn reproduces_multiplayer_qualification_games() {
    for (n, expected) in [(3, (3746616298, 23967)), (4, (3109031588, 28233))] {
        let mut digest = 2166136261u32;
        let mut count = 0;
        for seed in 0..128 {
            let mut game = InteractiveGame::new_with_strategy_names(
                Box::new(StandardRules::new()),
                vec!["Grandmaster".into(); n],
                seed,
            )
            .unwrap();
            while !game.is_over() {
                let action = game.get_bot_action(&GrandmasterStrategy).unwrap();
                count += 1;
                for b in serde_json::to_vec(&action).unwrap() {
                    digest = (digest ^ u32::from(b)).wrapping_mul(16777619);
                }
                game.apply_action(action).unwrap();
            }
            assert!(!game.history().truncated);
        }
        assert_eq!((digest, count), expected);
    }
}

#[test]
fn rejects_variants() {
    for (rules, n) in [
        ("PlayOut", 2),
        ("Standard+Grudges1", 2),
        ("Standard+Grudges3", 3),
        ("PlayOut", 4),
    ] {
        let make = || Box::new(StandardRules::from_name(rules, None).unwrap());
        let game = InteractiveGame::new(make(), n, 0).unwrap();
        assert!(game.get_bot_action(&GrandmasterStrategy).is_err());
        assert!(
            InteractiveGame::new_with_strategy_names(make(), vec!["Grandmaster".into(); n], 0)
                .is_err()
        );
        assert!(
            Game::new(
                make(),
                (0..n)
                    .map(|_| Box::new(GrandmasterStrategy) as Box<dyn Strategy>)
                    .collect(),
                0
            )
            .is_err()
        );
    }
}
