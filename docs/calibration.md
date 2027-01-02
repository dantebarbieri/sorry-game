# Bot calibration (`sorry:ffa4-playout`)

## Single-game review (`sorry-1`)

The review is separate from rating updates. Regenerate the table with
`cargo run -j2 --release -p sorry-core --example review_calibration` and replace
`sorry-core/src/review_calibration.json` with stdout after the run. Update the
anchor values in the example when the bot ratings below change. Bump the review
version in `frontend/src/lib/play/review.ts` when changing the model.

The example uses 300 seeds per configuration (10,800 games), sampling distinct
bots in shuffled order. Rows run from 2 to 4 players, Standard then Play Out,
hand sizes 0 through 5, using consecutive board sides. Each row groups the share
of decisions matching the highest immediate score in 20 percentage point bands.
Cells hold sample count, mean, 10th and 90th percentile of reference ratings.
Skip truncated games, seats with fewer than 12 scored choices and cells under
40 samples. The range covers the empirical middle 80% plus 40 points either way
for anchor uncertainty. It describes similar bots; coverage for people is unknown.
The anchors use the same four-player pool across variants, so treat estimates
as a comparison of play styles. Skipped colors share the same player-count row.

Grandmaster agreement is independent of calibration. For each scored decision
at a table supported by the engine, the review runs the current frozen policy
on the acting player's view before the play. Agreement counts exact move matches
per seat, including the policy's first choice in a tie. A disagreement alone
doesn't establish a mistake. The comparison stays out of private trend uploads.

Grades use the gap to the best other legal play, including equal scores even
when the detailed comparison shows the next distinct score. Gaps under two
progress points are Close. A lead earns Best or, from 12, Great. Brilliant
requires that same lead despite giving up personal progress to set opponents
back, with equal bonuses. A shortfall earns Inaccuracy, Mistake from eight or
Blunder from 25. These labels leave calibration and agreement unchanged.

## Official pool

The bots are fixed anchors in the rated pool (design §7.6). Their ratings come
from [`calibration.json`](../calibration.json), which is produced by the
`sorry-calibrate` CLI on top of the shared `game_ratings::calibrate` code.
The CLI's output is deterministic: the same seeds give a byte-identical file
for any thread count.

```bash
cargo run --release -p sorry-server --bin sorry-calibrate -- --report /tmp/report.md
```

Rerun it and commit the new `calibration.json` and the `ratings` in
[`bots.json`](../bots.json) whenever `RULES_REV`, the engine build string or a
strategy changes. `sorry-server/tests/calibration.rs` fails CI if the committed
file no longer imports for the current build.

## Method

- **Games:** 4-player Play Out games. Lineups are sampled with replacement and
  rotated across seats by `SeededLineups`.
- **Fitting:** Weng-Lin with ordered-pair composite likelihood. Greedy (the
  default bot) is pinned at μ = 25, which is 1500 on the display scale.
- **Pass 1, screening:** 4,000 games over every strategy (seed 999). Any
  strategy with a win rate below 1% is excluded and gets no bot account.
- **Pass 2, per-seed fits:** separate fits for seeds 1–5. The run starts at
  2,000 games per seed and doubles while any bot's spread across the seeds is
  more than 25 display points. It needed 32,000 games per seed: the spread was
  26.7 at 16,000.
- **Pass 3, pooled fit:** one fit over all 160,000 games. The pooled run is
  also checked against:
  - a held-out set from a separate seed;
  - a live-path probe through `update_weng_lin`;
  - synthetic recovery;
  - a repeated fixed-seed golden hash.

The fitting run is much larger than the design's ~10k games because the spread
gate required it. Pairwise outcomes within one game are correlated, so 10k
games left a spread of about 40 points.

## Results

Ratings are for engine build `sorry-server/0.1.0` with `RULES_REV` 2.

| Bot | Strategy | Rating | ±RD | Seed spread | Screening win rate |
|---|---|---:|---:|---:|---:|
| GreedyBot | Greedy | **1500** (anchor) | 20 | 0 | 38.4% |
| NotSorryBot | Not Sorry | 1499 | 20 | 13.0 | 37.6% |
| TeleporterBot | Teleporter | 1434 | 20 | 9.0 | 31.7% |
| SidekickBot | Sidekick | 1418 | 20 | 11.5 | 28.7% |
| SurvivorBot | Survivor | 1382 | 20 | 12.6 | 25.7% |
| ReverseBot | Reverse | 1340 | 20 | 12.3 | 24.7% |
| RandomBot | Random | 1147 | 20 | 8.2 | 10.9% |
| LoserBot | Loser | 912 | 20 | 9.1 | 3.1% |

A random 4-seat baseline wins 25% of games. No strategy fell below 1%, so none
is excluded. The RD of every bot is the 0.5 μ floor, which is 20 display
points.

### Acceptance evidence

- **Held-out set (2,000 games, seed 1000):**
  - log-loss is 0.570, against ln 2 = 0.693 for equal strength;
  - every bot's observed mean pairwise score is within 0.02 of the predicted
    score (the tolerance is 0.03).
- **Probe:** a new player rated 400 games as Not Sorry ends at 1477 ± 34. The
  fitted rating is 1499.
- **Synthetic recovery:** every parameter is recovered within 3 SE.
- **Golden:** a 500-game fixed-seed run and its fit hash to `02e846ca…` twice.

## Holding Grudges

Games with a hand of cards are unrated, so these win rates are only a guide to
difficulty and don't feed `calibration.json`. Each row is 20,000 four-player
Standard games with bots drawn at random for every seat; 25% is average.

| Hand size | Greedy | Not Sorry | Teleporter | Sidekick | Survivor | Reverse | Random | Loser | Turns |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 (no hand) | 38.5% | 38.4% | 32.3% | 29.3% | 25.8% | 23.2% | 9.2% | 2.8% | 208 |
| 1 | 41.6% | 41.5% | 34.5% | 33.4% | 29.9% | 14.0% | 4.4% | 0.1% | 161 |
| 2 | 42.8% | 43.2% | 35.8% | 33.3% | 30.0% | 11.4% | 2.9% | 0.1% | 145 |
| 3 | 42.9% | 43.7% | 36.6% | 33.4% | 30.9% | 9.5% | 2.4% | 0.0% | 137 |
| 4 | 44.1% | 44.6% | 36.1% | 34.4% | 30.3% | 7.5% | 2.2% | 0.0% | 139 |
| 5 | 45.1% | 45.4% | 36.4% | 33.5% | 29.5% | 6.5% | 2.1% | 0.0% | 158 |

```bash
cargo run --release -p sorry-core --example grudges_strength
```

## Deploying

In the accounts service:

1. Register the bots: `accounts-admin bots sync --manifest bots.json`.
2. Import the ratings: `accounts-admin calibration import calibration.json`.
   The import requires `ACCOUNTS_ENGINE_BUILD_SORRY=sorry-server/0.1.0` and
   `ACCOUNTS_RULES_VERSION_SORRY=2`.
