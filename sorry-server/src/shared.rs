//! The public copy of a finished game, for anyone who has a link to it.
//!
//! It is built from an allowlist. [`Stored`] names the only parts of a replay
//! bundle that are read at all, names come from the game's record, and
//! `GameHistory` is taken apart field by field, so a field added to it later
//! doesn't compile here until someone decides whether to publish it.

use game_accounts::share::{SharedSeat, shared_names};
use serde::{Deserialize, Serialize};
use sorry_core::history::GameHistory;
use sorry_core::replay_bundle::SIDE_NAMES;
use sorry_core::{REPLAY_FORMAT, RULES_REV, RulesName};
use uuid::Uuid;

use crate::history::is_human;
use crate::store::{GameConfig, SeatRecord};
use crate::strategies::available_strategies;

/// What is read of a stored `ReplayBundle`. Its `steps` say nothing `history`
/// doesn't, and their format changed with the variations.
#[derive(Deserialize)]
struct Stored {
    replay_format: u32,
    game: String,
    rules_rev: u32,
    header: StoredHeader,
    history: GameHistory,
}

#[derive(Deserialize)]
struct StoredHeader {
    seats: Vec<StoredSeat>,
}

#[derive(Deserialize)]
struct StoredSeat {
    symbol: String,
}

#[derive(Debug, Serialize)]
pub struct PublicSeat {
    pub seat: usize,
    pub display_name: String,
    /// Board color of the seat, as in the bundle.
    pub symbol: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_strategy: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicReplay {
    pub replay_format: u32,
    pub game: &'static str,
    pub rules_rev: u32,
    /// The seat of whoever made the link.
    pub shared_by: usize,
    pub seats: Vec<PublicSeat>,
    pub history: GameHistory,
}

/// `None` if `sharer` was not a person in this game, or if this version can't
/// play the stored replay.
pub fn build(
    bundle: &[u8],
    records: &[SeatRecord],
    config: &GameConfig,
    sharer: Uuid,
) -> Option<PublicReplay> {
    let Stored {
        replay_format,
        game,
        rules_rev,
        header: StoredHeader { seats },
        history,
    } = serde_json::from_slice(bundle).ok()?;
    let GameHistory {
        rules_rev: history_rev,
        rng_mode,
        seed,
        num_players,
        strategy_names,
        rules_name,
        initial_deck_order,
        starting_player,
        turns,
        winners,
        truncated,
    } = history;
    let n = records.len();
    if game != "sorry"
        || replay_format != REPLAY_FORMAT
        || rules_rev != RULES_REV
        || history_rev != RULES_REV
        || [seats.len(), num_players, strategy_names.len()] != [n; 3]
    {
        return None;
    }

    // The history also remembers who each seat started with.
    let person: Vec<bool> = (0..n)
        .map(|i| is_human(&records[i], config, i) || strategy_names[i] == "Human")
        .collect();
    let shared_by = (0..n).find(|&i| person[i] && records[i].account_id == Some(sharer))?;
    let visible: Vec<SharedSeat> = records
        .iter()
        .enumerate()
        .map(|(i, record)| SharedSeat {
            name: &record.name,
            public: i == shared_by || !person[i],
        })
        .collect();
    let known = |name: &String| available_strategies().contains(name);

    let seats = seats
        .iter()
        .zip(records)
        .zip(shared_names(&visible))
        .enumerate()
        .map(|(seat, ((stored, record), display_name))| {
            Some(PublicSeat {
                seat,
                display_name,
                symbol: SIDE_NAMES.into_iter().find(|s| *s == stored.symbol)?,
                bot_strategy: record.bot_strategy.clone().filter(known),
            })
        })
        .collect::<Option<_>>()?;
    let history = GameHistory {
        rules_rev: history_rev,
        rng_mode,
        seed,
        num_players,
        strategy_names: strategy_names
            .into_iter()
            .zip(&person)
            .map(|(name, person)| match (person, known(&name)) {
                (true, _) => "Human".to_string(),
                (false, true) => name,
                (false, false) => "Bot".to_string(),
            })
            .collect(),
        rules_name: RulesName::parse(&rules_name)?.to_string(),
        initial_deck_order,
        starting_player,
        turns,
        winners,
        truncated,
    };
    Some(PublicReplay {
        replay_format,
        game: "sorry",
        rules_rev,
        shared_by,
        seats,
        history,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sorry_core::{GreedyStrategy, InteractiveGame, ReplayMeta, build_replay_bundle};

    use crate::strategies::make_rules;

    const ANN: Uuid = Uuid::from_u128(0xa1);
    const BEN: Uuid = Uuid::from_u128(0xb2);
    const BOT: Uuid = Uuid::from_u128(0xc3);

    /// Ben was away too long, so a bot has his seat and his name is on a "Bot".
    fn forfeited_game() -> (Vec<SeatRecord>, GameConfig, Value) {
        let seat = |name: &str, strategy: Option<&str>, account_id| SeatRecord {
            name: name.into(),
            kind: if strategy.is_some() { "Bot" } else { "Human" }.into(),
            bot_strategy: strategy.map(Into::into),
            session_token: Some(format!("session-{name}")),
            account_id,
            guest: false,
        };
        let records = vec![
            seat("Player 2", None, Some(ANN)),
            seat("Benedict", Some("Greedy"), Some(BEN)),
            seat("Mia", Some("Greedy"), Some(BOT)),
            seat("Zebulon", None, None),
        ];
        let strategy_names: Vec<String> =
            ["Human", "Human", "Greedy", "Human"].map(Into::into).into();
        let config = GameConfig {
            seed: 7,
            rules: "PlayOut+Grudges3".into(),
            num_players: 4,
            creator: 0,
            turn_timer_secs: Some(60),
            strategy_names: strategy_names.clone(),
            ledger: None,
            started_at: None,
            forfeits: vec![(1, 100)],
            finished_reported: vec![],
            human_actions: 1,
            seat_sides: None,
            party_id: None,
        };
        let rules = || make_rules(&config.rules).unwrap();
        let mut game =
            InteractiveGame::new_with_strategy_names(rules(), strategy_names.clone(), 7).unwrap();
        let mut actions = vec![];
        while !game.is_over() {
            let action = game.get_bot_action(&GreedyStrategy).unwrap();
            game.apply_action(action.clone()).unwrap();
            actions.push(action);
        }
        let meta = ReplayMeta {
            variant: Some("secret-variant".into()),
            engine_build: "secret-build".into(),
            config: json!({ "note": "secret-config" }),
            seats: records
                .iter()
                .map(|r| {
                    let id = r.account_id.map(|id| id.to_string());
                    (r.name.clone(), id, r.bot_strategy.clone())
                })
                .collect(),
        };
        let bundle = build_replay_bundle(rules(), strategy_names, 7, &actions, meta).unwrap();
        (records, config, serde_json::to_value(bundle).unwrap())
    }

    #[test]
    fn only_the_sharer_and_the_bots_are_named() {
        let (records, config, mut stored) = forfeited_game();
        // Fields nobody knows about yet stay behind, wherever they are.
        for place in ["", "/header", "/header/seats/3", "/history"] {
            stored.pointer_mut(place).unwrap()["chat"] = json!("secret-chat");
        }
        stored["steps"][0]["annotation"] = json!("secret-note");
        let bytes = serde_json::to_vec(&stored).unwrap();

        let copy = build(&bytes, &records, &config, ANN).unwrap();
        assert_eq!(copy.shared_by, 0);
        let names: Vec<_> = copy.seats.iter().map(|s| s.display_name.as_str()).collect();
        assert_eq!(names, ["Player 2", "Player 2 (1)", "Mia", "Player 4"]);
        // It plays exactly as before.
        let original: GameHistory = serde_json::from_value(stored["history"].clone()).unwrap();
        assert_eq!(copy.history, original);

        let text = serde_json::to_string(&copy).unwrap();
        let ids = [ANN, BEN, BOT].map(|id| id.to_string());
        for secret in ["Benedict", "Zebulon", "secret", "session", "account"]
            .into_iter()
            .chain(ids.iter().map(String::as_str))
        {
            assert!(!text.contains(secret), "{secret} is in the public copy");
        }

        // Someone who forfeited can still share, and only then has a name.
        let bens = build(&bytes, &records, &config, BEN).unwrap();
        assert_eq!(bens.seats[1].display_name, "Benedict");
        assert_eq!(bens.seats[0].display_name, "Player 1");
        // Even if the forfeit was not recorded, the history knows a person began.
        let mut forgotten = config.clone();
        forgotten.forfeits.clear();
        let copy = build(&bytes, &records, &forgotten, ANN).unwrap();
        assert_eq!(copy.seats[1].display_name, "Player 2 (1)");
        assert!(build(&bytes, &records, &config, BOT).is_none());
    }

    /// The exact fields, so that a new one is noticed.
    #[test]
    fn the_public_fields_are_these() {
        let (records, config, stored) = forfeited_game();
        let bytes = serde_json::to_vec(&stored).unwrap();
        let copy = build(&bytes, &records, &config, ANN).unwrap();
        let copy = serde_json::to_value(copy).unwrap();
        let keys = |value: &Value| {
            let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys.join(" ")
        };
        assert_eq!(
            keys(&copy),
            "game history replay_format rules_rev seats shared_by"
        );
        assert_eq!(
            keys(&copy["seats"][1]),
            "bot_strategy display_name seat symbol"
        );
        assert_eq!(
            keys(&copy["history"]),
            "initial_deck_order num_players rng_mode rules_name rules_rev seed \
             starting_player strategy_names truncated turns winners"
        );
        assert_eq!(keys(&copy["history"]["turns"][0]), "actions player");
        for turn in copy["history"]["turns"].as_array().unwrap() {
            for action in turn["actions"].as_array().unwrap() {
                let expected = match action["type"].as_str().unwrap() {
                    "Draw" => "card type",
                    "ChooseCard" => "card hand_index type",
                    "Play" => "bumps card mv slides type",
                    _ => "type",
                };
                assert_eq!(keys(action), expected);
            }
        }
    }

    #[test]
    fn free_text_in_the_history_is_not_repeated() {
        let (records, config, mut stored) = forfeited_game();
        stored["history"]["strategy_names"][2] = json!("Bot of Zebulon");
        let bytes = serde_json::to_vec(&stored).unwrap();
        let copy = build(&bytes, &records, &config, ANN).unwrap();
        assert_eq!(copy.history.strategy_names[2], "Bot");
        stored["history"]["rules_name"] = json!("Zebulon's rules");
        let bytes = serde_json::to_vec(&stored).unwrap();
        assert!(build(&bytes, &records, &config, ANN).is_none());
    }

    #[test]
    fn replays_from_other_versions() {
        let (records, config, stored) = forfeited_game();
        let copy = |change: &dyn Fn(&mut Value)| {
            let mut stored = stored.clone();
            change(&mut stored);
            build(
                &serde_json::to_vec(&stored).unwrap(),
                &records,
                &config,
                ANN,
            )
        };
        assert!(copy(&|_| ()).is_some());
        assert!(
            copy(&|b| b["steps"] = json!([{ "old": true }])).is_some(),
            "steps in an older format don't matter"
        );
        assert!(copy(&|b| b["replay_format"] = json!(REPLAY_FORMAT + 1)).is_none());
        assert!(copy(&|b| b["rules_rev"] = json!(1)).is_none());
        assert!(copy(&|b| b["history"]["rules_rev"] = json!(1)).is_none());
        assert!(copy(&|b| b["header"]["seats"] = json!([])).is_none());
        assert!(build(b"{}", &records, &config, ANN).is_none());
    }
}
