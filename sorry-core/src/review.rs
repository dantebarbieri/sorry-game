//! Postgame only. The evaluator sees the board and the acting hand. Replay
//! bookkeeping (including the initial deal) stays outside its boundary.
use crate::strategies::util::distance_to_home;
use crate::{
    Action, BoardState, Card, GameHistory, GrandmasterStrategy, Move, PlayerId, Rules,
    StandardRules, Strategy, StrategyView, apply_move, legal_moves, strategies::validate_table,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Review {
    pub draws: usize,
    pub playable: usize,
    pub expected: f64,
    pub choices: Vec<Choice>,
    pub elo: Option<[i32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub index: usize,
    #[serde(default)]
    pub grade: Option<Grade>,
    pub played: Evaluation,
    pub alternative: Evaluation,
    pub best: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grandmaster: Option<Comparison>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grade {
    Brilliant,
    Great,
    Best,
    Close,
    Inaccuracy,
    Mistake,
    Blunder,
}

// The existing score is in quarter points. A tied top score can have a much
// weaker displayed alternative because the comparison skips equivalent plays.
fn grade(gap: i32, traded_progress: bool) -> Grade {
    match gap {
        -7..=7 => Grade::Close,
        48.. if traded_progress => Grade::Brilliant,
        48.. => Grade::Great,
        8..=47 => Grade::Best,
        ..=-100 => Grade::Blunder,
        -99..=-32 => Grade::Mistake,
        _ => Grade::Inaccuracy,
    }
}

#[test]
fn grades_use_quarter_points_and_keep_ties_close() {
    assert_eq!(grade(0, true), Grade::Close);
    assert_eq!(grade(-7, false), Grade::Close);
    assert_eq!(grade(-8, false), Grade::Inaccuracy);
    assert_eq!(grade(-32, false), Grade::Mistake);
    assert_eq!(grade(-100, false), Grade::Blunder);
    assert_eq!(grade(47, true), Grade::Best);
    assert_eq!(grade(48, false), Grade::Great);
    assert_eq!(grade(48, true), Grade::Brilliant);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comparison {
    pub play: Action,
    pub matched: bool,
}

// Only public state before this play. Generate moves in engine order: the
// frozen policy keeps the first tie, whereas grading reorders alternatives.
fn recommend(rules: &dyn Rules, view: &StrategyView) -> Option<Action> {
    let mut board = BoardState::from_positions(view.pawn_positions.clone());
    let card = view.drawn_card?;
    let p = view.my_player;
    let legal = legal_moves(rules, &board, p, card);
    // The deterministic policy ignores the Strategy trait's RNG argument.
    let mut rng = rand::rngs::mock::StepRng::new(0, 0);
    let mv = GrandmasterStrategy.choose_move(view, rules, card, &legal, &mut rng);
    let (bumps, slides) = apply_move(rules, &mut board, p, &mv);
    Some(Action::Play {
        card,
        mv,
        bumps,
        slides,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evaluation {
    pub play: Action,
    pub progress: i32,
    pub setback: i32,
    pub bonus: i32,
}

impl Evaluation {
    fn score(&self) -> i32 {
        self.progress * 4 + self.setback + self.bonus * 4
    }
}

fn distance(rules: &dyn Rules, board: &BoardState, player: PlayerId) -> i32 {
    board
        .pawns_of(player)
        .iter()
        .map(|s| distance_to_home(rules, *s, player) as i32)
        .sum()
}

fn evaluate(rules: &dyn Rules, board: &BoardState, p: PlayerId, cards: &[Card]) -> Vec<Evaluation> {
    let mut options = Vec::new();
    for (i, &card) in cards.iter().enumerate() {
        if cards[..i].contains(&card) {
            continue;
        }
        for mv in legal_moves(rules, board, p, card) {
            let mut after = board.clone();
            let (bumps, slides) = apply_move(rules, &mut after, p, &mv);
            let setback = (0..board.num_players() as u8)
                .map(PlayerId)
                .filter(|&q| q != p)
                .map(|q| distance(rules, &after, q) - distance(rules, board, q))
                .sum();
            let bonus = if rules.is_winner(&after, p) {
                500
            } else if rules.grants_extra_turn(card) {
                8
            } else {
                0
            };
            options.push(Evaluation {
                play: Action::Play {
                    card,
                    mv,
                    bumps,
                    slides,
                },
                progress: distance(rules, board, p) - distance(rules, &after, p),
                setback,
                bonus,
            });
        }
    }
    options
}

// Chance of a draw that could move on this board, before seeing it. Count
// unseen cards uniformly (unknown opponents' hands pooled with the stock).
fn movable(rules: &dyn Rules, board: &BoardState, p: PlayerId, card: Card) -> bool {
    legal_moves(rules, board, p, card)
        .iter()
        .any(|m| *m != Move::Pass)
}

fn remove(cards: &mut Vec<Card>, card: Card) -> Option<()> {
    let i = cards.iter().position(|&c| c == card)?;
    cards.swap_remove(i);
    Some(())
}

pub fn review(h: &GameHistory, sides: Option<Vec<u8>>) -> Option<Vec<Review>> {
    let n = h.num_players;
    if h.truncated
        || h.winners.is_empty()
        || h.rules_rev != crate::RULES_REV
        || !(2..=4).contains(&n)
    {
        return None;
    }
    let rules = StandardRules::from_name(&h.rules_name, sides).ok()?;
    if rules.num_players() < n {
        return None;
    }
    let starts: Vec<_> = (0..n as u8)
        .map(|i| rules.start_area(PlayerId(i)))
        .collect();
    let mut board = BoardState::fresh(n, rules.pawns_per_player(), &starts);
    let mut deal = h.initial_deck_order.clone();
    let mut hands = vec![vec![]; n];
    for hand in &mut hands {
        for _ in 0..rules.hand_size() {
            hand.push(deal.pop()?);
        }
    }
    let mut reports: Vec<_> = (0..n).map(|_| Review::default()).collect();
    let mut unseen = rules.build_deck();
    let qualified = validate_table(GrandmasterStrategy.name(), n, &h.rules_name).is_ok();
    let mut discard = Vec::new();
    let mut last_bump_victim = None;
    let mut index = 0;
    for turn in &h.turns {
        let p = turn.player;
        let report = reports.get_mut(p.0 as usize)?;
        let hand = &mut hands[p.0 as usize];
        for action in &turn.actions {
            match action {
                Action::Reshuffle => {
                    unseen = rules.build_deck();
                    discard.clear();
                }
                Action::Draw { card } => {
                    let mut pool = unseen.clone();
                    for &held in hand.iter() {
                        remove(&mut pool, held)?;
                    }
                    if !pool.contains(card) {
                        return None;
                    }
                    let mut count = 0;
                    for (i, &c) in pool.iter().enumerate() {
                        if !pool[..i].contains(&c) && movable(&rules, &board, p, c) {
                            count += pool.iter().filter(|&&x| x == c).count();
                        }
                    }
                    report.draws += 1;
                    report.expected += count as f64 / pool.len() as f64;
                    report.playable += usize::from(movable(&rules, &board, p, *card));
                    hand.push(*card);
                }
                Action::Play {
                    card, mv, bumps, ..
                } => {
                    if hand.len() != rules.hand_size() + 1 {
                        return None;
                    }
                    let mut options = evaluate(&rules, &board, p, hand);
                    let pos = options.iter().position(|e| &e.play == action)?;
                    let played = options.swap_remove(pos);
                    // Skip forced moves, identical Start pawns and score ties.
                    let high = options
                        .iter()
                        .map(Evaluation::score)
                        .max()
                        .unwrap_or(i32::MIN);
                    let best = played.score() >= high;
                    let other = options
                        .into_iter()
                        .filter(|e| e.score() != played.score())
                        .max_by_key(Evaluation::score);
                    if let Some(alternative) = other {
                        let grandmaster = if qualified {
                            let view = StrategyView {
                                my_player: p,
                                num_players: n,
                                hand: vec![],
                                drawn_card: Some(hand[0]),
                                pawn_positions: board.all_positions().to_vec(),
                                discard: discard.clone(),
                                deck_remaining: unseen.len() - 1,
                                current_player_turn: p,
                                last_bump_victim,
                            };
                            let play = recommend(&rules, &view)?;
                            Some(Comparison {
                                matched: &play == action,
                                play,
                            })
                        } else {
                            None
                        };
                        report.choices.push(Choice {
                            index,
                            grade: Some(grade(
                                played.score() - high,
                                played.progress < alternative.progress
                                    && played.setback > alternative.setback
                                    && played.bonus == alternative.bonus,
                            )),
                            played,
                            alternative,
                            best,
                            grandmaster,
                        });
                    }
                    remove(hand, *card)?;
                    remove(&mut unseen, *card)?;
                    discard.push(*card);
                    if let Some(last) = bumps.last() {
                        last_bump_victim = Some(last.player);
                    }
                    apply_move(&rules, &mut board, p, mv);
                    index += 1;
                }
                _ => {}
            }
        }
    }
    let finished = rules.resolve_winners(&board, n);
    if !rules.game_over(&finished, n) {
        return None;
    }
    let variant = crate::RulesName::parse(&h.rules_name)?;
    let row = (n - 2) * 12 + usize::from(variant.play_out) * 6 + variant.hand_size;
    for report in &mut reports {
        report.elo = estimate(report, row);
    }
    Some(reports)
}

// Matched bot-game distribution, by player count, rules, then top-choice
// fraction in 20 percentage point bands. Widen the empirical middle 80%
// by two anchor RDs on each side. This is descriptive, not a skill CI.
fn estimate(report: &Review, row: usize) -> Option<[i32; 3]> {
    type Table = Vec<[Option<[i32; 4]>; 5]>;
    static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
    let total = report.choices.len();
    if total < 12 {
        return None;
    }
    let hits = report.choices.iter().filter(|c| c.best).count();
    let table = TABLE.get_or_init(|| {
        serde_json::from_str(include_str!("review_calibration.json")).expect("review calibration")
    });
    let [_, mean, low, high] = table[row][(5 * hits / total).min(4)]?;
    Some([mean, low.min(mean) - 40, high.max(mean) + 40])
}
