# Bot calibration (`sorry:ffa4-playout`)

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

## Deploying

In the accounts service:

1. Register the bots: `accounts-admin bots sync --manifest bots.json`.
2. Import the ratings: `accounts-admin calibration import calibration.json`.
   The import requires `ACCOUNTS_ENGINE_BUILD_SORRY=sorry-server/0.1.0` and
   `ACCOUNTS_RULES_VERSION_SORRY=2`.
