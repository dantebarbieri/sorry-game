//! Independent placements and reviews for the single-game estimator.
use rand::{RngCore, SeedableRng, seq::SliceRandom};
use sorry_core::*;
use std::fmt::Write;

struct Mix(Box<dyn Strategy>, Box<dyn Strategy>, u32);
impl Mix {
    fn pick(&self, rng: &mut dyn RngCore) -> &dyn Strategy {
        if rng.next_u32() % 100 < self.2 {
            &*self.1
        } else {
            &*self.0
        }
    }
}
impl Strategy for Mix {
    fn name(&self) -> &str {
        "Mix"
    }
    fn choose_card(&self, view: &StrategyView, rules: &dyn Rules, rng: &mut dyn RngCore) -> usize {
        self.pick(rng).choose_card(view, rules, rng)
    }
    fn choose_move(
        &self,
        view: &StrategyView,
        rules: &dyn Rules,
        card: Card,
        legal: &[Move],
        rng: &mut dyn RngCore,
    ) -> Move {
        self.pick(rng).choose_move(view, rules, card, legal, rng)
    }
}
const TRAIN: usize = 11;
fn bot(index: usize) -> Box<dyn Strategy> {
    match index {
        0 => Box::new(GreedyStrategy),
        1 => Box::new(NotSorryStrategy),
        2 => Box::new(TeleporterStrategy),
        3 => Box::new(SidekickStrategy),
        4 => Box::new(SurvivorStrategy),
        5 => Box::new(ReverseStrategy),
        6 => Box::new(RandomStrategy),
        7 => Box::new(LoserStrategy),
        8..=10 => Box::new(Mix(bot(0), bot(6), [10, 30, 60][index - 8])),
        11 => Box::new(Mix(bot(1), bot(6), 20)),
        12 => Box::new(Mix(bot(4), bot(7), 15)),
        13 => Box::new(Mix(bot(2), bot(3), 50)),
        14 => Box::new(GrandmasterStrategy),
        _ => unreachable!(),
    }
}

fn batch(phase: usize, cell: usize) -> String {
    if phase == 0 && !matches!(cell, 0 | 12 | 24 | 30) {
        return String::new();
    }
    let n = 2 + cell / 12;
    let hand = cell % 6;
    let play_out = cell % 12 >= 6;
    let limit = if cell.is_multiple_of(12) { 15 } else { 14 };
    let mut out = String::new();
    let count = [12000, 1650, 880, 900, 1200][phase];
    for i in 0..count {
        let seed = 51_000_000_000u64 + (phase * 100_000_000 + cell * 1_000_000 + i) as u64;
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed ^ 0x6e9b);
        let mut ids: Vec<_> = (0..if phase >= 3 { limit } else { TRAIN }).collect();
        ids.shuffle(&mut rng);
        ids.truncate(n);
        if phase == 0 && i % 3 == 0 {
            ids[rng.next_u32() as usize % n] = TRAIN + rng.next_u32() as usize % (limit - TRAIN);
        }
        let rules =
            StandardRules::with_seat_sides((0..n as u8).collect(), play_out).with_hand_size(hand);
        let h = Game::new(Box::new(rules), ids.iter().map(|&b| bot(b)).collect(), seed)
            .unwrap()
            .play()
            .unwrap();
        if h.truncated {
            continue;
        }
        if phase == 0 {
            write!(out, "{cell},{i}").unwrap();
            for (p, b) in ids.iter().enumerate() {
                let rank = h
                    .winners
                    .iter()
                    .position(|q| q.0 as usize == p)
                    .unwrap_or(n);
                write!(out, ",{b},{rank}").unwrap();
            }
            out.push('\n');
            continue;
        }
        for (b, r) in ids.iter().zip(review::review(&h, None).unwrap()) {
            let Some(features) = r.features() else {
                continue;
            };
            let [rating, lo, hi] = r.elo.unwrap_or_default();
            write!(out, "{cell},{i},{b},{rating},{lo},{hi}").unwrap();
            for value in features {
                write!(out, ",{value:.10}").unwrap();
            }
            out.push('\n');
        }
    }
    out
}
fn main() {
    let phase = match std::env::args().nth(1).as_deref() {
        Some("ratings") => 0,
        Some("train") => 1,
        Some("intervals") => 2,
        Some("dev") => 3,
        Some("test") => 4,
        _ => panic!("expected ratings, train, intervals, dev or test"),
    };
    let workers: Vec<_> = (0..9)
        .map(|i| {
            std::thread::spawn(move || {
                (i..36)
                    .step_by(9)
                    .map(|c| (c, batch(phase, c)))
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut parts: Vec<_> = workers
        .into_iter()
        .flat_map(|w| w.join().unwrap())
        .collect();
    parts.sort_by_key(|r| r.0);
    for (_, s) in parts {
        print!("{s}");
    }
}
