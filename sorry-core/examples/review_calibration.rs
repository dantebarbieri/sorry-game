use sorry_core::*;

fn main() {
    let mut table = Vec::new();
    for players_count in 2..=4 {
        for play_out in [false, true] {
            for hand in 0..=5 {
                let mut bins = vec![Vec::new(); 5];
                for seed in 0..300 {
                    let bots: Vec<Box<dyn Strategy>> = vec![
                        Box::new(GreedyStrategy),
                        Box::new(NotSorryStrategy),
                        Box::new(TeleporterStrategy),
                        Box::new(SidekickStrategy),
                        Box::new(SurvivorStrategy),
                        Box::new(ReverseStrategy),
                        Box::new(RandomStrategy),
                        Box::new(LoserStrategy),
                    ];
                    let ratings = [1500, 1499, 1434, 1418, 1382, 1340, 1147, 912];
                    use rand::{SeedableRng, seq::SliceRandom};
                    let mut lineup: Vec<_> = bots.into_iter().zip(ratings).collect();
                    lineup.shuffle(&mut rand::rngs::StdRng::seed_from_u64(seed + 10000));
                    let (players, anchors): (Vec<_>, Vec<_>) =
                        lineup.into_iter().take(players_count).unzip();
                    let rules = StandardRules::with_seat_sides(
                        (0..players_count as u8).collect(),
                        play_out,
                    )
                    .with_hand_size(hand);
                    let h = Game::new(Box::new(rules), players, seed)
                        .unwrap()
                        .play()
                        .unwrap();
                    if h.truncated {
                        continue;
                    }
                    for (r, elo) in review::review(&h, None).unwrap().into_iter().zip(anchors) {
                        if r.choices.len() >= 12 {
                            bins[(5 * r.choices.iter().filter(|c| c.best).count()
                                / r.choices.len())
                            .min(4)]
                            .push(elo);
                        }
                    }
                }
                let mut row = Vec::new();
                for mut bin in bins {
                    bin.sort();
                    let n = bin.len();
                    row.push(if n >= 40 {
                        Some([
                            n,
                            bin.iter().sum::<usize>() / n,
                            bin[n / 10],
                            bin[n * 9 / 10],
                        ])
                    } else {
                        None
                    });
                }
                table.push(row);
            }
        }
    }
    println!("{}", serde_json::to_string(&table).unwrap());
}
