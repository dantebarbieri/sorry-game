//! Bot calibration for the `sorry:ffa4-playout` pool (design §7.6).
//!
//! Plays seeded 4-player Play Out games between the bots in `bots.json`,
//! fits Weng-Lin latents with the shared `game_ratings::calibrate` code
//! (default bot anchored at 1500 display) and writes a `calibration.json`
//! that `accounts-admin calibration import` accepts.
//!
//! Passes:
//! 1. screen: win rate of every strategy; below 1% is excluded from fitting;
//! 2. per-seed fits over the 5 fitting seeds (seed spread check; the game
//!    count doubles until the spread is within 25 display points);
//! 3. pooled fit over all seeds, then held-out, live-path probe, synthetic
//!    recovery and fixed-seed golden evidence.

use std::fmt::Write as _;
use std::path::PathBuf;

use clap::Parser;
use game_ratings::calibrate::{
    Acceptance, CalibrationFile, Fit, FitSpec, HeldOutCell, Model, Observation, Parameter,
    ParameterKind, Probe, Recovery, SeedSpread, SeededLineups, StrategyWinRate, duel, fit,
    held_out_log_loss, import_json, predicted_score,
};
use game_ratings::{ALGORITHM_VERSION, RankedPlayer, WengLinRating, update_weng_lin};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sorry_core::StandardRules;
use sorry_core::game::Game;
use sorry_server::strategies::make_strategy;

const POOL: &str = "sorry:ffa4-playout";
const SEATS: usize = 4;
const GOLDEN_GAMES: usize = 500;
const GOLDEN_SEED: u64 = 4242;
const PROBE_GAMES: usize = 400;
const PROBE_SEED: u64 = 927;
const RECOVERY_SEED: u64 = 31;
const MAX_SPREAD_DISPLAY: f64 = 25.0;

#[derive(Parser)]
#[command(about = "Calibrate Sorry! bot ratings for the sorry:ffa4-playout pool")]
struct Args {
    /// Bot manifest listing the strategies to calibrate.
    #[arg(long, default_value = "bots.json")]
    manifest: PathBuf,
    /// Output calibration file.
    #[arg(long, default_value = "calibration.json")]
    out: PathBuf,
    /// Optional Markdown summary.
    #[arg(long)]
    report: Option<PathBuf>,
    /// Fitting games per seed (doubled while the seed spread is too wide).
    #[arg(long, default_value_t = 2000)]
    games_per_seed: usize,
    #[arg(long, default_value_t = 2000)]
    held_out_games: usize,
    #[arg(long, default_value_t = 4000)]
    screen_games: usize,
    #[arg(long, value_delimiter = ',', default_values_t = [1u64, 2, 3, 4, 5])]
    seeds: Vec<u64>,
    #[arg(long, default_value_t = 1000)]
    held_out_seed: u64,
    #[arg(long, default_value_t = 999)]
    screen_seed: u64,
    /// The default bot, pinned at 1500.
    #[arg(long, default_value = "Greedy")]
    anchor: String,
    /// Must equal the accounts service's `ACCOUNTS_ENGINE_BUILD_SORRY`.
    #[arg(long)]
    engine_build: Option<String>,
    #[arg(long)]
    threads: Option<usize>,
}

#[derive(Deserialize)]
struct Manifest {
    bots: Vec<ManifestBot>,
}

#[derive(Deserialize)]
struct ManifestBot {
    strategy: String,
}

/// One finished game: strategy index and finishing place (1-based) per seat.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct Outcome {
    lineup: Vec<usize>,
    ranks: Vec<usize>,
}

fn play_one(names: &[String], lineup: &[usize], seed: u64) -> Option<Outcome> {
    let strategies = lineup
        .iter()
        .map(|&i| make_strategy(&names[i]).expect("manifest strategy"))
        .collect();
    let history = Game::new(Box::new(StandardRules::new_play_out()), strategies, seed)
        .expect("valid game")
        .play()
        .expect("game completes");
    if history.truncated || history.winners.len() != lineup.len() {
        return None;
    }
    let mut ranks = vec![0; lineup.len()];
    for (place, pid) in history.winners.iter().enumerate() {
        ranks[pid.0 as usize] = place + 1;
    }
    Some(Outcome {
        lineup: lineup.to_vec(),
        ranks,
    })
}

/// Plays `games` seeded games in parallel. Lineups and game seeds come from
/// one sequential `SeededLineups` stream, so results do not depend on the
/// thread count. Truncated games are dropped (and counted).
fn play_batch(
    names: &[String],
    pool: &[usize],
    seed: u64,
    games: usize,
    threads: usize,
) -> (Vec<Outcome>, usize) {
    let mut rng = SeededLineups::new(seed);
    let plan: Vec<(Vec<usize>, u64)> = (0..games)
        .map(|i| {
            let lineup = rng
                .lineup(pool.len(), SEATS, i)
                .expect("lineup")
                .into_iter()
                .map(|j| pool[j])
                .collect();
            (lineup, rng.next_u64())
        })
        .collect();
    let chunk = games.div_ceil(threads.max(1)).max(1);
    let results: Vec<Option<Outcome>> = std::thread::scope(|s| {
        let handles: Vec<_> = plan
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|(lineup, seed)| play_one(names, lineup, *seed))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("worker"))
            .collect()
    });
    let truncated = results.iter().filter(|r| r.is_none()).count();
    (results.into_iter().flatten().collect(), truncated)
}

/// Ordered-pair composite observations (as `free_for_all`), aggregated by
/// weight. Same-strategy pairs carry a constant likelihood and are skipped.
/// `param` maps strategy index to parameter index.
fn observations(outcomes: &[Outcome], param: &[Option<usize>]) -> Vec<Observation> {
    let n = param.iter().flatten().count();
    let mut beats = vec![vec![0u64; n]; n];
    for o in outcomes {
        for (i, (&a, &ra)) in o.lineup.iter().zip(&o.ranks).enumerate() {
            for (j, (&b, &rb)) in o.lineup.iter().zip(&o.ranks).enumerate() {
                if i != j && ra < rb {
                    let (Some(a), Some(b)) = (param[a], param[b]) else {
                        continue;
                    };
                    if a != b {
                        beats[a][b] += 1;
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (a, row) in beats.iter().enumerate() {
        for (b, &w) in row.iter().enumerate() {
            if w > 0 {
                out.push(Observation {
                    weight: w as f64,
                    ..duel(a, b, 1.0)
                });
                out.push(Observation {
                    weight: w as f64,
                    ..duel(b, a, 0.0)
                });
            }
        }
    }
    out
}

fn display(model: Model, latent: f64) -> f64 {
    1500.0 + (latent - model.prior()) * model.display_scale()
}

fn spread_display(model: Model, estimates: &[f64]) -> f64 {
    let max = estimates.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = estimates.iter().copied().fold(f64::INFINITY, f64::min);
    (max - min) * model.display_scale()
}

fn uniform(rng: &mut SeededLineups) -> f64 {
    (rng.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Hash of a fixed-seed 500-game run and its fit (games + fit are rerun).
fn golden(names: &[String], pool: &[usize], spec: &FitSpec, param: &[Option<usize>]) -> String {
    let (outcomes, _) = play_batch(names, pool, GOLDEN_SEED, GOLDEN_GAMES, 1);
    let fitted = fit(spec, &observations(&outcomes, param)).expect("golden fit");
    let bytes = serde_json::to_vec(&(&outcomes, &fitted)).expect("serialize");
    sha256_hex(&bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let threads = args.threads.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    });
    let engine_build = args
        .engine_build
        .clone()
        .unwrap_or_else(sorry_server::store::engine_build);
    let rules_version = sorry_core::RULES_REV.to_string();
    let manifest: Manifest = serde_json::from_str(&std::fs::read_to_string(&args.manifest)?)?;
    let names: Vec<String> = manifest
        .bots
        .into_iter()
        .map(|b| b.strategy)
        .filter(|s| sorry_core::strategies::validate_table(s, 4, "PlayOut").is_ok())
        .collect();
    for n in &names {
        make_strategy(n)?;
    }
    if args.seeds.len() != 5 || args.seeds.contains(&args.held_out_seed) {
        return Err("need 5 fitting seeds distinct from the held-out seed".into());
    }
    let model = Model::WengLin;

    // Pass 1: screen every strategy.
    let all: Vec<usize> = (0..names.len()).collect();
    let (screen, screen_truncated) =
        play_batch(&names, &all, args.screen_seed, args.screen_games, threads);
    let mut seats = vec![0u64; names.len()];
    let mut wins = vec![0u64; names.len()];
    for o in &screen {
        for (&s, &r) in o.lineup.iter().zip(&o.ranks) {
            seats[s] += 1;
            if r == 1 {
                wins[s] += 1;
            }
        }
    }
    let win_rate = |i: usize| wins[i] as f64 / seats[i] as f64;
    let included: Vec<usize> = all
        .iter()
        .copied()
        .filter(|&i| win_rate(i) >= 0.01)
        .collect();
    let excluded: Vec<String> = all
        .iter()
        .filter(|&&i| win_rate(i) < 0.01)
        .map(|&i| names[i].clone())
        .collect();
    eprintln!(
        "screen: {} games ({} truncated); excluded {:?}",
        screen.len(),
        screen_truncated,
        excluded
    );
    let mut param = vec![None; names.len()];
    for (p, &s) in included.iter().enumerate() {
        param[s] = Some(p);
    }
    let anchor = included
        .iter()
        .position(|&s| names[s] == args.anchor)
        .ok_or("anchor strategy missing or excluded")?;
    let spec = FitSpec {
        model,
        anchor,
        parameters: included
            .iter()
            .map(|&s| Parameter {
                id: names[s].clone(),
                kind: ParameterKind::Bot,
            })
            .collect(),
    };

    // Pass 2: per-seed fits, doubling until the spread check passes.
    let mut games_per_seed = args.games_per_seed;
    let (per_seed, per_seed_fits) = loop {
        let mut runs = Vec::new();
        let mut fits = Vec::new();
        for &seed in &args.seeds {
            let (outcomes, truncated) =
                play_batch(&names, &included, seed, games_per_seed, threads);
            let f = fit(&spec, &observations(&outcomes, &param))?;
            eprintln!(
                "seed {seed}: {} games ({truncated} truncated), {} iterations",
                outcomes.len(),
                f.iterations
            );
            runs.push(outcomes);
            fits.push(f);
        }
        let worst = (0..spec.parameters.len())
            .map(|p| {
                let e: Vec<f64> = fits.iter().map(|f: &Fit| f.estimates[p].latent).collect();
                spread_display(model, &e)
            })
            .fold(0.0, f64::max);
        eprintln!("{games_per_seed} games/seed: worst seed spread {worst:.1} display");
        if worst <= MAX_SPREAD_DISPLAY {
            break (runs, fits);
        }
        games_per_seed *= 2;
    };
    let seed_spreads: Vec<SeedSpread> = spec
        .parameters
        .iter()
        .enumerate()
        .map(|(p, param)| SeedSpread {
            parameter_id: param.id.clone(),
            estimates: per_seed_fits
                .iter()
                .map(|f| f.estimates[p].latent)
                .collect(),
        })
        .collect();

    // Pass 3: pooled fit.
    let pooled: Vec<Outcome> = per_seed.into_iter().flatten().collect();
    let fitting_games = pooled.len() as u64;
    let fitted = fit(&spec, &observations(&pooled, &param))?;

    // Held-out games from a separate seed.
    let (held, _) = play_batch(
        &names,
        &included,
        args.held_out_seed,
        args.held_out_games,
        threads,
    );
    let held_obs = observations(&held, &param);
    let (held_out_loss, ln2) = held_out_log_loss(&spec, &fitted, &held_obs)?;
    let mut held_out_cells = Vec::new();
    for (p, parameter) in spec.parameters.iter().enumerate() {
        let (mut games, mut pairs, mut observed, mut predicted) = (0u64, 0u64, 0.0, 0.0);
        for o in &held {
            let mut involved = false;
            for (i, (&a, &ra)) in o.lineup.iter().zip(&o.ranks).enumerate() {
                if param[a] != Some(p) {
                    continue;
                }
                for (j, (&b, &rb)) in o.lineup.iter().zip(&o.ranks).enumerate() {
                    let Some(q) = param[b] else { continue };
                    if i == j || q == p {
                        continue;
                    }
                    involved = true;
                    pairs += 1;
                    observed += if ra < rb { 1.0 } else { 0.0 };
                    predicted += predicted_score(&spec, &fitted, &duel(p, q, 1.0))?;
                }
            }
            games += u64::from(involved);
        }
        held_out_cells.push(HeldOutCell {
            id: parameter.id.clone(),
            games,
            observed: observed / pairs as f64,
            predicted: predicted / pairs as f64,
        });
    }

    // Live-path probe: the strongest non-anchor bot, rated from the prior
    // by the production Weng-Lin update against fixed fitted bots.
    let probe_param = (0..spec.parameters.len())
        .filter(|&p| p != anchor)
        .max_by(|&a, &b| {
            fitted.estimates[a]
                .latent
                .total_cmp(&fitted.estimates[b].latent)
        })
        .expect("a non-anchor bot");
    let mut rng = SeededLineups::new(PROBE_SEED);
    let mut probe = WengLinRating::default();
    for g in 0..PROBE_GAMES {
        let mut lineup = rng.lineup(included.len(), SEATS, 0)?;
        let probe_seat = g % SEATS;
        lineup[probe_seat] = probe_param;
        let lineup: Vec<usize> = lineup.into_iter().map(|p| included[p]).collect();
        let game_seed = rng.next_u64();
        let Some(o) = play_one(&names, &lineup, game_seed) else {
            continue;
        };
        let players: Vec<RankedPlayer> = o
            .lineup
            .iter()
            .zip(&o.ranks)
            .enumerate()
            .map(|(seat, (&s, &place))| {
                let e = &fitted.estimates[param[s].expect("included")];
                RankedPlayer {
                    rating: if seat == probe_seat {
                        probe
                    } else {
                        WengLinRating {
                            mu: e.latent,
                            sigma: e.fixed_uncertainty,
                            games: 0,
                            last_rated_at: None,
                        }
                    },
                    place,
                    fixed: seat != probe_seat,
                }
            })
            .collect();
        probe = update_weng_lin(&players, g as i64)?[probe_seat];
    }
    let probe = Probe {
        parameter_id: spec.parameters[probe_param].id.clone(),
        games: PROBE_GAMES as u64,
        final_display: display(model, probe.mu),
        fitted_display: display(model, fitted.estimates[probe_param].latent),
        final_rd: probe.sigma * model.display_scale(),
    };

    // Synthetic recovery: outcomes drawn from the fitted latents as truth.
    let truth: Vec<f64> = fitted.estimates.iter().map(|e| e.latent).collect();
    let mut rng = SeededLineups::new(RECOVERY_SEED);
    let mut synthetic = Vec::new();
    for _ in 0..fitting_games {
        let lineup = rng.lineup(truth.len(), SEATS, 0)?;
        // Plackett-Luce-free shortcut: pairwise outcomes under the model.
        for i in 0..SEATS {
            for j in (i + 1)..SEATS {
                let (a, b) = (lineup[i], lineup[j]);
                if a == b {
                    continue;
                }
                let p = predicted_score(&spec, &fitted, &duel(a, b, 1.0))?;
                let (w, l) = if uniform(&mut rng) < p {
                    (a, b)
                } else {
                    (b, a)
                };
                synthetic.push(duel(w, l, 1.0));
                synthetic.push(duel(l, w, 0.0));
            }
        }
    }
    let recovered = fit(&spec, &synthetic)?;
    let synthetic_recovery: Vec<Recovery> = recovered
        .estimates
        .iter()
        .zip(&truth)
        .map(|(e, &t)| Recovery {
            parameter_id: e.id.clone(),
            truth: t,
            fitted: e.latent,
            standard_error: e.standard_error,
        })
        .collect();

    let golden_sha256 = golden(&names, &included, &spec, &param);
    let repeated_golden_sha256 = golden(&names, &included, &spec, &param);

    let win_rates = included
        .iter()
        .chain(all.iter().filter(|i| !included.contains(i)))
        .map(|&i| StrategyWinRate {
            parameter_id: names[i].clone(),
            games: seats[i],
            wins: wins[i] as f64,
        })
        .collect();

    let file = CalibrationFile {
        format_version: 1,
        algo_version: ALGORITHM_VERSION.to_string(),
        pool: POOL.to_string(),
        engine_build: engine_build.clone(),
        rules_version: rules_version.clone(),
        fitting_games,
        held_out_games: held.len() as u64,
        seeds: args.seeds.clone(),
        held_out_seed: args.held_out_seed,
        spec,
        fit: fitted,
        excluded_strategies: excluded,
        win_rates,
        acceptance: Acceptance {
            held_out_cells,
            held_out_log_loss: held_out_loss,
            equal_strength_log_loss: ln2,
            probe,
            synthetic_recovery,
            golden_games: GOLDEN_GAMES as u64,
            golden_sha256,
            repeated_golden_sha256,
            seed_spreads,
        },
    };
    let json = serde_json::to_string_pretty(&file)?;
    import_json(&json, &engine_build, &rules_version)
        .map_err(|e| format!("calibration failed its own acceptance gates: {e}"))?;
    std::fs::write(&args.out, format!("{json}\n"))?;
    eprintln!("wrote {}", args.out.display());

    let mut report = String::new();
    writeln!(
        report,
        "| Bot | Rating | ±RD | Latent μ | SE | Screen win rate |\n|---|---:|---:|---:|---:|---:|"
    )?;
    for e in &file.fit.estimates {
        let wr = file
            .win_rates
            .iter()
            .find(|w| w.parameter_id == e.id)
            .expect("win rate");
        writeln!(
            report,
            "| {} | {:.0} | {:.0} | {:.3} | {:.3} | {:.1}% |",
            e.id,
            display(model, e.latent),
            e.fixed_uncertainty * model.display_scale(),
            e.latent,
            e.standard_error,
            100.0 * wr.wins / wr.games as f64
        )?;
    }
    for id in &file.excluded_strategies {
        let wr = file
            .win_rates
            .iter()
            .find(|w| &w.parameter_id == id)
            .expect("win rate");
        writeln!(
            report,
            "| {id} (excluded) | — | — | — | — | {:.2}% |",
            100.0 * wr.wins / wr.games as f64
        )?;
    }
    writeln!(
        report,
        "\nFitting games: {} ({} per seed × seeds {:?}); held-out: {} (seed {}), log-loss {:.4} vs ln 2 = {:.4}; probe {}: {:.0} ± {:.0} vs fitted {:.0}.",
        file.fitting_games,
        games_per_seed,
        file.seeds,
        file.held_out_games,
        file.held_out_seed,
        file.acceptance.held_out_log_loss,
        ln2,
        file.acceptance.probe.parameter_id,
        file.acceptance.probe.final_display,
        file.acceptance.probe.final_rd,
        file.acceptance.probe.fitted_display,
    )?;
    print!("{report}");
    if let Some(path) = args.report {
        std::fs::write(path, report)?;
    }
    Ok(())
}
