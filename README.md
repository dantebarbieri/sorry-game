# Sorry! Simulator

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A web-based [Sorry!](https://en.wikipedia.org/wiki/Sorry!_(game)) board game — play it in your browser, watch bots play, or simulate thousands of games to test strategies. Powered by a Rust engine compiled to WebAssembly and rendered in 3D with three.js.

> **Status: in progress.** The Rust engine, WASM bridge, 3D board renderer, interactive local play, and replay with transport controls are all working. The polished play-mode UI, interactive rules page, batch simulator UI, and networked multiplayer server are planned but not yet built — see [Roadmap](#roadmap).

## Features

### Shipped

- **Rust core engine** — full Sorry! rules (Standard + a "Play Out" variant that establishes 1st→4th placement), deterministic seeded RNG, `GameHistory` captures every action for reproducible replay.
- **2D board** (default) — a flat SVG board that turns to face you, marks the pawns you can move and animates every move. Switch between 2D and 3D in the header.
- **3D board renderer** (optional) — procedural three.js scene with classic square topology, animated pawn motion including hop arcs, slides, bumps, and 7-splits. LIGHT / DARK skin palettes on the same geometry; future texture-driven themes (Classic / Modern / Neon) slot into the same `BoardSkin` interface.
- **Interactive local play** (`/renderer-probe`) — click or keyboard-navigate your pawn and its highlighted legal destinations; the engine validates every action. Handles Sorry! bumps, 11-Swap, 7-Splits with a two-step on-board picker, and an 11 "may" Pass election. ARIA live region announces every turn.
- **Per-seat viewer** with animated camera rotation to that seat's edge view (500 ms ease).
- **Replay** (`/replay/{local_ref}`, legacy `/replay?ref=`) — a finished online game's stored replay bundle (participants only for account games; see `docs` in game-accounts `history.md`). The simulator's per-game replay runs a simulated game entirely client-side, steps forward / back / scrubs through every play with animation, auto-play, and a final placement readout. Pure TS reducer, no WASM calls mid-replay.
- **Shared replays** (`/shared/{token}`) — anyone who played a finished online game with an account can turn its replay into a public link, and turn it off again. See [Shared replays](#shared-replays).
- **Play Out variant** — an alternate ruleset that continues after the first finisher so the game resolves full placement order.
- **Party links** (`/party/{uuid}`) — everyone who opens the same link lands in one online room: the first person creates it (Standard, 4 seats), later ones join it. No account needed.
- **Holding Grudges variation** — hold a hand of 1–5 cards (3 suggested): draw one, then play any card you hold. A 2 repeats the turn. Combines with Standard or Play Out, locally, online and in the simulator. Unrated.

### Roadmap

- **Interactive rules page** — a walkthrough that teaches Sorry! by letting the reader click through each card type on a live mini-board.
- **Polished play mode** — a top-level `/play` route with local hot-seat, vs-bot, and a proper HUD (hand / drawn-card panel, score display, game setup dialog).
- **Batch simulator UI** — run thousands of games with configurable strategies in a Web Worker, live progress, per-player stats, and per-game replay (mirrors the pattern in [skyjo](https://github.com/dantebarbieri/skyjo)).
- **Networked multiplayer** — `sorry-server` (axum + tokio + WebSocket) is scaffolded; lobby and live play UI are not yet wired up.
- **More strategies** — engine currently ships a `Random` strategy; Greedy / heuristic / MCTS are next.
- **Textured skins** — Classic Hasbro repaint, modern repaint, imagined themes like Neon.

## Architecture

```
sorry-core/     Rust library — engine, rules, strategies, GameHistory, Simulator
sorry-wasm/     wasm-bindgen wrapper exposing the engine to JavaScript
sorry-server/   axum + WebSocket host for networked multiplayer (scaffolded)
frontend/      SvelteKit + TypeScript + three.js (Vite)
```

All game logic lives in Rust. The frontend is a pure consumer — it reads state and histories from the WASM module and never computes legal moves or game state itself. The renderer animates transitions from one engine-committed state to the next; it does not invent geometry (the engine publishes `board_geometry()` with normalized coordinates and per-player adjacency).

Uses SvelteKit (not React) and pnpm. For prior-art on the crate layout, WASM bridge patterns, Web Worker simulation, and replay architecture, see the sibling [skyjo](https://github.com/dantebarbieri/skyjo) project.

## Getting Started

### Development

Prerequisites: [Rust](https://rustup.rs/), [wasm-pack](https://rustwasm.github.io/wasm-pack/installer/), [Node.js ≥ 22](https://nodejs.org/), and [pnpm](https://pnpm.io/).

1. **Build the WASM module**

   ```bash
   cd sorry-wasm
   wasm-pack build --target web --out-dir ../frontend/src/lib/pkg
   ```

   The WASM glue lives inside the SvelteKit source tree (not `static/`) so Vite can resolve the generated JS as an ES module. The `pkg/` directory is gitignored.

2. **Install frontend dependencies**

   ```bash
   cd frontend
   pnpm install
   ```

3. **Start the dev server**

   ```bash
   pnpm dev
   ```

   Vite starts at [http://localhost:5173/sorry/](http://localhost:5173/sorry/). Online replays open at `/sorry/replay/<local_ref>`.

The site lives at `https://games.danteb.com/sorry/`, next to the other games, so its base path is `/sorry` everywhere, including development. The proxy removes `/sorry`, so the server's and nginx's own routes start at `/`. Paths in this README leave it out. In the frontend, build links with `resolve` from `$app/paths`; `src/lib/__tests__/paths.test.ts` fails on a path that starts at the root of the host, and on a storage name without the `sorry:` prefix.

To rebuild WASM after Rust changes, re-run `wasm-pack build` from `sorry-wasm/`.

### Lint & Test

```bash
# Rust
cd sorry-core && cargo clippy -- -D warnings
cd sorry-core && cargo test
cd sorry-wasm && cargo clippy -- -D warnings

# Frontend
cd frontend && pnpm check      # svelte-check / TypeScript
cd frontend && pnpm test       # vitest unit tests for the replay reducer + cursor
```

`pnpm check:browser` plays through the production build in a real browser, behind a proxy that removes `/sorry` as the public one does. CI runs only its checks of shared replays (`--only shares`). It needs `pnpm build`, `cargo build -p sorry-server` and, once, `pnpm exec playwright install chromium webkit`. Add `--browser webkit` for WebKit.

`pnpm check:nginx` runs `docker/nginx.conf` in a local nginx (`NGINX_BIN` names the binary, default `nginx`) and checks that no seat token or shared replay link reaches its logs, and that shared replays have their own headers. CI runs it.

## Shared accounts (optional)

`sorry-server` can integrate with the shared [game-accounts](https://github.com/dantebarbieri/game-accounts) service for sign-in, account-bound seats, game history, and rated games. With `ACCOUNTS_INTERNAL_URL` unset (the default) accounts are fully disabled and online play is anonymous, exactly as before.

Server environment (read at startup; a partial config is a startup error):

| Variable | Purpose |
|---|---|
| `ACCOUNTS_INTERNAL_URL` | Internal URL of the accounts service. Setting it enables accounts. |
| `ACCOUNTS_PUBLIC_URL` | Address shared by accounts and every game, `https://games.danteb.com`, without a path. It's also the token issuer. Advertised in `/api/meta`. |
| `ACCOUNTS_GAME_ID` | Game id registered with accounts (`sorry`). |
| `ACCOUNTS_CREDENTIAL_FILE` | Path to the game's service credential (a mounted secret). |
| `STATE_DIR` | Durable state directory; the accounts outbox shares `STATE_DIR/game.db`. |

Behavior when enabled:

- Casual rooms and party links need only a name. A request without an `Authorization` header gets an anonymous seat, which its session token alone can resume; a header that isn't a valid game token is refused with 401, never treated as anonymous (503, or close code 1013, while the server can't reach accounts to check it). Matchmaking, rated games, `/api/me/rooms` and `/api/history/local` need an account.
- Signed-in players (guest or full) get seats bound to their account, and only that account can return to them; reconnects send a `Hello` with a fresh game token, and revoked sessions are closed with code 4401.
- A game is reported as **casual** when every seat has an account (bots use bot accounts) and the rules are Play Out with 4 seats.
- **Rated** games (pool `sorry:ffa4-playout`) come only from matchmaking: Play Out, 4 seats, a turn timer, and four full (non-guest) human accounts. Humans vs bots never counts for rating: any game with a bot seat is casual, and accounts refuses rated matches with bots (`bot_present`). Bots keep their calibrated ratings, shown on bot profiles and seat badges, as a reference to compare against. A rated player disconnected on their turn gets a 2-minute reconnect grace (instead of the turn-timer autoplay); after it they forfeit (a `disconnect` outcome, ranked last) and a bot finishes their seat, while they stay the rated participant. Forfeits are recorded only while accounts is healthy (`penalties_allowed()`): during an outage the turn timer autoplays their turns without penalty, and the grace restarts in full when health returns. Reaping a rated room where everyone left is gated the same way.
- The replay of a game with any account in it opens only for those accounts. `last_replay_seats` in the room state lists the seats that can open it, so it isn't offered to anyone else.
- Bot accounts come from [`bots.json`](bots.json): register them with `accounts-admin bots sync --manifest bots.json`. Their fixed ratings in the rated pool come from [`calibration.json`](calibration.json) (`accounts-admin calibration import calibration.json`); see [docs/calibration.md](docs/calibration.md) for the method, results and how to rerun `sorry-calibrate`.
- **Matchmaking** (design §10.2): signed-in players can queue for a rated (`sorry:ffa4-playout`, full accounts only) or casual (`sorry:casual-playout`) match from the online landing page. Accounts sends the server a `create_room` request; the server opens a Play Out room with the matched seats reserved (casual matches may fill the rest with bots; a rated request with a bot seat is refused with `bot_present`), and starts it (reporting `open_match` with the request id) once every matched player has joined. Rooms nobody fills by `join_deadline`, or that accounts cancels, are closed. Match links and turn alerts (`/rooms/{code}`) open the room through `/play?room={code}` and return the signed-in player to their seat, on any device. Signed out, the page offers **Sign in** and comes back. A seat taken by name in another room is only given up if the player says so. While in a room, the page's address is `/rooms/{code}`.
- Each turn change posts a turn snapshot, and connected players report presence every 20 s. Realtime turn timers restart in full after a server restart, and quiesce pauses are credited back.
- **Local games vs the computer** (`/play` Local mode, one human seat) are saved to the signed-in full account's history: the browser queues the finished game in `localStorage` and posts it to `POST /api/history/local`, which replays it with the server engine, stores it with its replay and reports it (casual, unrated, facet `mode: local`). If nobody is signed in when the game ends, or accounts can't be reached, the game waits in the browser for the full account last connected there and is sent as soon as that account connects. If there is none, or the last one signed out, the next full account to connect is asked whether to add it. Guests, pass-and-play and unfinished games aren't recorded. See "Browser-played games" in game-accounts `docs/history.md`.

### Shared replays

"Share replay", on a finished online game and on `/replay/{local_ref}`, makes a link that anyone can open, `/shared/{token}`. The rules, the endpoints and how a deleted account ends its links are in [`replay-links.md`](https://github.com/dantebarbieri/game-accounts/blob/main/docs/replay-links.md) of game-accounts. Links are kept in the `replay_shares` table of `game.db`, which the accounts crate creates and older versions ignore.

- `sorry-server/src/shared.rs` builds the public copy from an allowlist. It reads only the parts of a stored bundle it names, takes names from the game's record, and takes `GameHistory` apart field by field, so a new field there doesn't compile until someone decides whether to publish it. Only the sharer and the bots are named. A person who forfeited to a bot stays hidden.
- The copy leaves out the bundle's `steps`, `header.config` and `engine_build`: the viewer plays `history`, which has every card and move.
- Every hand is shown. In Holding Grudges those were hidden during the game; without hands, every card was already played face up.
- A replay this version can't play (another `replay_format` or `rules_rev`) can't be shared, and a link to one says so.
- Games that are only in the browser can't be shared. One that was sent to the player's history can be, from its replay page.
- Each address may change 120 links and open 300 shared replays in 10 minutes. The address is the last public one in `X-Forwarded-For`, which nginx sets.
- The page needs no account and shows no account header. The site has no service worker, so nothing keeps a copy.

### Deploy admin commands

The image ships `game-admin`, run as `docker exec <svc> game-admin …` (design §8.5 and §13.1). None of them depend on accounts.

| Command | Purpose |
|---|---|
| `quiesce [--ttl SECS]` / `release` / `status` | The quiesce barrier. While it's held, room creation returns `updating`, action commits return `paused`, and timers freeze. It auto-releases after at most 120 s. |
| `drain on\|off` | Stop or resume creating rooms, from both the lobby and matchmaking `create_room`. Live games carry on. |
| `check-compat [--state-dir DIR] [--json]` | Run in the **candidate** image against the live `game.db`, opened read-only. Exits 1 and lists every `active` game that wouldn't resume: its `rules_rev` differs from this engine's, or its log doesn't replay to the stored `state_hash`es. |
| `export-replays <dir> [--state-dir DIR]` | Writes `<local_ref>.json` for every stored replay bundle, plus a newly built bundle for each finished game that has none. The output is the input to the frontend `replay-check`. |

`quiesce`, `release`, `status` and `drain` talk to the admin listener on `127.0.0.1:9090` inside the container (`ADMIN_ADDR`). `check-compat` and `export-replays` read the store from `--state-dir` or `STATE_DIR`. Exit codes: 0 means OK, 1 means a check or request failed, 2 means a usage error.

### Vendored accounts packages

The browser package `@danteb/accounts-client` isn't published to npm. It's built from a pinned game-accounts commit and committed as a tarball in `frontend/vendor/`, referenced from `package.json` via `file:`. The site header uses its framework-neutral `<accounts-header>` widget (`@danteb/accounts-client/header`, wrapped by `src/lib/components/AccountHeader.svelte`) bound to the app's single shared `AccountsClient`; it appears on every page once `/api/meta` advertises accounts and is absent otherwise. The client calls `/accounts/v1` on the page's own address and never uses the address in `/api/meta`, so in development sign-in needs something serving `/accounts` beside the game. Opening a page never creates an account; only **Continue as guest** does. CI and Docker need nothing beyond `pnpm install --frozen-lockfile`. To bump them, edit `REV` in `frontend/scripts/vendor-accounts.mjs`, the only pin to change by hand, then:

```bash
cd frontend
node scripts/vendor-accounts.mjs   # clones, builds, and packs into vendor/
pnpm install                       # refresh pnpm-lock.yaml integrity
cargo check --manifest-path ../Cargo.toml   # refresh Cargo.lock
```

The script also sets the Rust `game-accounts` and `game-ratings` `rev` in `sorry-server/Cargo.toml` to the same commit.

## License

MIT — see [LICENSE](LICENSE).

The 3D piece model is by 3P3D (Thingiverse #84406), used under CC-BY — see `frontend/static/models/ATTRIBUTION.txt`.

This project is not affiliated with Hasbro, Inc. "Sorry!" is a registered trademark of Hasbro.
