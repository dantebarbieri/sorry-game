//! Frozen two-player RL1 policy. Score each legal resulting board with
//! the original distance prior plus the learned residual. Keep the first tie.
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

impl Strategy for GrandmasterStrategy {
    fn name(&self) -> &str {
        "Grandmaster"
    }
    fn describe(&self) -> StrategyDescription {
        StrategyDescription{name:self.name().into(),summary:"Weighs progress toward Home against chances to bump or be bumped. Two players, Standard rules only.".into(),complexity:Complexity::Medium}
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
                    let mut at = pos;
                    let mut steps = 0;
                    while at != rules.home(p) {
                        at = rules.forward_neighbor(at, p).expect("path to home");
                        steps += 1;
                        assert!(steps <= rules.spaces().len());
                    }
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
