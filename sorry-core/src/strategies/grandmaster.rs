//! Standard Grandmaster scores each legal resulting board. Two seats use the
//! RL1 network and its prior; larger tables have separately trained weights.
use crate::{
    BoardState, Card, Complexity, Move, PlayerId, Rules, Space, Strategy, StrategyDescription,
    StrategyView, apply_move,
};
use std::sync::OnceLock;
#[derive(Debug, Default, Clone, Copy)]
pub struct GrandmasterStrategy;
#[derive(serde::Deserialize)]
struct Prior {
    weights: [f64; 4],
}
#[derive(serde::Deserialize)]
struct Model {
    params: Vec<f32>,
}
const N: usize = 16;
const H: usize = 8;
const OUTPUT: usize = N * H;
const SKIP: usize = OUTPUT + H;
const SIZE: usize = SKIP + N;
type Input = [f32; N];
fn dot(w: &[f32], x: &Input) -> f32 {
    w.iter().zip(x).map(|(a, b)| a * b).sum()
}

fn forward(w: &[f32], x: &Input) -> (f32, [f32; H]) {
    let mut y = dot(&w[SKIP..], x);
    let hidden = std::array::from_fn(|h| {
        let a = dot(&w[h * N..(h + 1) * N], x).max(0.);
        y += a * w[OUTPUT + h];
        a
    });
    (y, hidden)
}

fn features(board: &BoardState, me: PlayerId, rules: &dyn Rules) -> Input {
    let mut x = [0.; 16];
    x[0] = 1.;
    for (offset, p) in [(1, me), (8, PlayerId(1 - me.0))] {
        let exit = rules.start_exit(p);
        for &pos in board.pawns_of(p) {
            match rules.classify(pos).unwrap() {
                Space::Home(_) => x[offset] += 1.,
                Space::StartArea(_) => x[offset + 1] += 1.,
                Space::Safety(_, i) => {
                    x[offset + 2] += 1.;
                    x[offset + 3] += f32::from(i) / 5.;
                }
                Space::Track(_) => {
                    if pos == exit {
                        x[offset + 4] += 1.;
                    }
                    let mut at = pos;
                    for i in 1..=12 {
                        at = rules.forward_neighbor(at, p).unwrap();
                        if at == rules.home(p) {
                            x[offset + 5] += 1.;
                            break;
                        }
                        if board.pawns_of(PlayerId(1 - p.0)).contains(&at) {
                            x[offset + 6] += 1. / i as f32;
                        }
                    }
                }
            }
        }
    }
    x[15] = x[1] - x[8];
    x
}

// Start, Home, safety, start exit, within 12, opponent mean, leader, home count squared.
// Checkpoint SHA-256: 6c0bb2973b49978d0fb2095dd14c2d3277279d76ed35f3fb70292d55172f91b2
const TABLE_3: [f64; 8] = [
    0.013496274430009475,
    -0.0026078107135323603,
    0.9960959325508025,
    0.5424271177400122,
    0.11641208606747075,
    -0.6738596692239893,
    0.8777584715229053,
    0.2542306853384001,
];
// Checkpoint SHA-256: 97717c696f540aa17e1100b4649aa2bbe6234e84f4c2af503bd0638270b0d502
// Freeze the values read by the qualification binary. One ULP can break a tie.
const TABLE_4: [f64; 8] = [
    -0.9486415398355328,
    0.5733433501477455,
    0.6860232387962375,
    1.0,
    0.6783580745879584,
    -0.53231105525202,
    0.25351286841810555,
    -0.5220710850022745,
];

fn distance_to_home(mut pos: crate::SpaceId, player: PlayerId, rules: &dyn Rules) -> usize {
    let mut distance = 0;
    while pos != rules.home(player) {
        pos = rules.forward_neighbor(pos, player).expect("path to home");
        distance += 1;
        assert!(distance <= rules.spaces().len());
    }
    distance
}

fn multiplayer(v: &StrategyView, rules: &dyn Rules, legal: &[Move], w: &[f64; 8]) -> Move {
    let me = v.my_player;
    let value = |board: &BoardState, p: PlayerId| -> f64 {
        board
            .pawns_of(p)
            .iter()
            .map(|&pos| {
                if pos == rules.start_area(p) {
                    return -10. - 10. * w[0];
                }
                if pos == rules.home(p) {
                    return 82. + 10. * w[1];
                }
                let distance = distance_to_home(pos, p, rules);
                let mut score = 65. - distance as f64;
                if matches!(rules.classify(pos), Some(Space::Safety(..))) {
                    score += 5. * w[2];
                }
                if pos == rules.start_exit(p) {
                    score += 12. * w[3];
                }
                if distance <= 12 {
                    score += 5. * w[4];
                }
                score
            })
            .sum()
    };
    let mut best = (f64::NEG_INFINITY, 0);
    for (i, mv) in legal.iter().enumerate() {
        let mut board = BoardState::from_positions(v.pawn_positions.clone());
        apply_move(rules, &mut board, me, mv);
        let mut sum = 0.;
        let mut leader = f64::NEG_INFINITY;
        for p in (0..v.num_players as u8).map(PlayerId).filter(|&p| p != me) {
            let rating = value(&board, p);
            sum += rating;
            leader = leader.max(rating);
        }
        let home = board
            .pawns_of(me)
            .iter()
            .filter(|&&pos| pos == rules.home(me))
            .count();
        let score = value(&board, me)
            - (1. + w[5]) * sum / (v.num_players - 1) as f64
            - (0.25 + 0.5 * w[6]) * leader
            + 3. * w[7] * (home * home) as f64;
        if score > best.0 {
            best = (score, i);
        }
    }
    legal[best.1].clone()
}

impl Strategy for GrandmasterStrategy {
    fn name(&self) -> &str {
        "Grandmaster"
    }
    fn describe(&self) -> StrategyDescription {
        StrategyDescription {
            name:self.name().into(),
            summary:"Uses a model trained for this table size to weigh progress toward Home and threats from opponents. Standard rules, no hand.".into(),
            complexity:Complexity::Medium,
        }
    }
    fn choose_move(
        &self,
        v: &StrategyView,
        rules: &dyn Rules,
        _: Card,
        legal: &[Move],
        _: &mut dyn rand::RngCore,
    ) -> Move {
        if legal.len() == 1 {
            return legal[0].clone();
        }
        match v.num_players {
            3 => return multiplayer(v, rules, legal, &TABLE_3),
            4 => return multiplayer(v, rules, legal, &TABLE_4),
            2 => {}
            _ => unreachable!("unsupported table size"),
        }
        static POLICY: OnceLock<(Prior, Model)> = OnceLock::new();
        let (prior, model) = POLICY.get_or_init(|| {
            let model: Model =
                serde_json::from_slice(include_bytes!("grandmaster-rl1.json")).unwrap();
            assert_eq!(model.params.len(), SIZE);
            (
                serde_json::from_slice(include_bytes!("grandmaster-prior.json")).unwrap(),
                model,
            )
        });
        let mut best = (f64::NEG_INFINITY, 0);
        let me = v.my_player;
        let other = PlayerId(1 - me.0);
        let w = prior.weights;
        let value = |board: &BoardState, p: PlayerId| -> f64 {
            board
                .pawns_of(p)
                .iter()
                .map(|&pos| {
                    if pos == rules.start_area(p) {
                        return -10. - 10. * w[0];
                    }
                    if pos == rules.home(p) {
                        return 75. + 10. * w[1];
                    }
                    let steps = distance_to_home(pos, p, rules);
                    let safe = matches!(rules.classify(pos), Some(Space::Safety(..)));
                    65. - steps as f64 + if safe { 5. + 5. * w[2] } else { 0. }
                })
                .sum()
        };
        for (i, mv) in legal.iter().enumerate() {
            let mut board = BoardState::from_positions(v.pawn_positions.clone());
            apply_move(rules, &mut board, me, mv);
            let s = value(&board, me) - (1. + w[3]) * value(&board, other);
            let score = s / 6. + f64::from(forward(&model.params, &features(&board, me, rules)).0);
            if score > best.0 {
                best = (score, i);
            }
        }
        legal[best.1].clone()
    }
}
