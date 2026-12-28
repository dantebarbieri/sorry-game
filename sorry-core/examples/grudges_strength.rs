//! Win rates of every bot under Holding Grudges, against random lineups.
//!
//! ```bash
//! cargo run --release -p sorry-core --example grudges_strength
//! ```

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use sorry_core::{
    Game, GreedyStrategy, LoserStrategy, NotSorryStrategy, RandomStrategy, ReverseStrategy,
    SidekickStrategy, StandardRules, Strategy, SurvivorStrategy, TeleporterStrategy,
};

const GAMES: u64 = 20_000;

fn strategies() -> Vec<Box<dyn Strategy>> {
    vec![
        Box::new(GreedyStrategy),
        Box::new(NotSorryStrategy),
        Box::new(TeleporterStrategy),
        Box::new(SidekickStrategy),
        Box::new(SurvivorStrategy),
        Box::new(ReverseStrategy),
        Box::new(RandomStrategy),
        Box::new(LoserStrategy),
    ]
}

fn main() {
    let names: Vec<String> = strategies().iter().map(|s| s.name().to_string()).collect();
    println!("| Hand size | {} | Turns |", names.join(" | "));
    println!("|---:|{}---:|", "---:|".repeat(names.len()));
    for hand_size in [0, 1, 2, 3, 4, 5] {
        let mut wins = vec![0u32; names.len()];
        let mut seats = vec![0u32; names.len()];
        let mut turns = 0;
        for seed in 0..GAMES {
            let mut rng = StdRng::seed_from_u64(seed);
            let lineup: Vec<usize> = (0..4).map(|_| rng.gen_range(0..names.len())).collect();
            let bots = lineup.iter().map(|i| strategies().remove(*i)).collect();
            let rules = StandardRules::new().with_hand_size(hand_size);
            let history = Game::new(Box::new(rules), bots, seed)
                .unwrap()
                .play()
                .unwrap();
            turns += history.turns.len();
            for i in &lineup {
                seats[*i] += 1;
            }
            if let Some(w) = history.winners.first() {
                wins[lineup[w.0 as usize]] += 1;
            }
        }
        let cells: Vec<String> = wins
            .iter()
            .zip(&seats)
            .map(|(w, s)| format!("{:.1}%", *w as f64 / *s as f64 * 100.0))
            .collect();
        println!(
            "| {hand_size} | {} | {:.0} |",
            cells.join(" | "),
            turns as f64 / GAMES as f64
        );
    }
}
