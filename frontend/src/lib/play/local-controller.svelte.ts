import type { BoardGeometry } from '#lib/board/geometry.ts';
import { isGameOver, type GameStateView } from '#lib/board/state.ts';
import type { StepCommand } from '#lib/board/BoardCanvas.svelte';
import { findLastPlay, type GameHistory, type Move, type PlayerAction } from '#lib/board/actions.ts';
import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';
import type { PlayController, PlaySetup } from './types';
import { activeSeatSides, DEFAULT_SETUP } from './types';
import type { FinishedLocalGame } from './local-history.ts';

interface CreateResponse {
	game_id: number;
	state: GameStateView;
}
interface StateResponse {
	state: GameStateView;
}

export class LocalController implements PlayController {
	finishedHistory = $state.raw<GameHistory | null>(null);
	#geometry = $state<BoardGeometry | null>(null);
	#gameState = $state<GameStateView | null>(null);
	#lastStep = $state<StepCommand | undefined>(undefined);
	#error = $state<string | null>(null);
	#stepping = $state(false);
	#setup = $state<PlaySetup>(DEFAULT_SETUP);
	#gameId: number | null = null;
	#onFinished: ((game: FinishedLocalGame) => void) | undefined;
	/** Everything needed to replay the current game (for verified history). */
	#record: {
		clientGameId: string;
		setup: PlaySetup;
		seed: number;
		startedAt: Date;
		actions: PlayerAction[];
		reported: boolean;
	} | null = null;

	constructor(onFinished?: (game: FinishedLocalGame) => void) {
		this.#onFinished = onFinished;
	}

	get geometry() {
		return this.#geometry;
	}
	get gameState() {
		return this.#gameState;
	}
	get lastStep() {
		return this.#lastStep;
	}
	get error() {
		return this.#error;
	}
	get stepping() {
		return this.#stepping;
	}
	get setup() {
		return this.#setup;
	}
	get gameOver() {
		return this.#gameState !== null && isGameOver(this.#gameState);
	}

	async newGame(setup: PlaySetup = this.#setup) {
		this.finishedHistory = null;
		this.#setup = setup;
		try {
			const wasm = await loadWasm();
			if (!this.#geometry) {
				this.#geometry = parseJsonOrThrow<BoardGeometry>(
					wasm.get_board_geometry(setup.rules)
				);
			}
			if (this.#gameId !== null) {
				wasm.destroy_interactive_game(this.#gameId);
				this.#gameId = null;
			}
			// Build contiguous arrays for active seats only. `seats` carries
			// the board side (color) for each engine player so the core
			// can set up starts / homes on the right sides of the board.
			// Human seats still need a placeholder strategy name (the
			// engine indexes by player) but the strategy is never invoked
			// for them; human turns flow through `apply_action`.
			const sides = activeSeatSides(setup);
			const strategy_names = sides.map((side) => {
				const seat = setup.seats[side];
				return seat.type === 'Bot' ? seat.strategy : 'Random';
			});
			const seed = Math.floor(Math.random() * 1_000_000_000);
			const created = parseJsonOrThrow<CreateResponse>(
				wasm.create_interactive_game(
					JSON.stringify({ strategy_names, seats: sides, seed, rules: setup.rules })
				)
			);
			this.#gameId = created.game_id;
			this.#record = {
				clientGameId: crypto.randomUUID(),
				setup: $state.snapshot(setup) as PlaySetup,
				seed,
				startedAt: new Date(),
				actions: [],
				reported: false
			};
			this.#gameState = created.state;
			this.#lastStep = undefined;
			this.#error = null;
		} catch (e) {
			this.#error = e instanceof Error ? e.message : String(e);
		}
	}

	async #refreshAfterAction(action: PlayerAction) {
		if (this.#gameId === null) return;
		const wasm = await loadWasm();
		const post = parseJsonOrThrow<StateResponse>(
			wasm.get_game_state(this.#gameId, -1)
		).state;
		const history = parseJsonOrThrow<GameHistory>(wasm.get_game_history(this.#gameId));
		const play = findLastPlay(history, post.current_turn);
		this.#gameState = post;
		this.#reportIfFinished(history, wasm.get_engine_build());
		// Picking a card from the hand doesn't move anything yet.
		if (play && action.type === 'PlayMove') {
			this.#lastStep = {
				record: play.record,
				player: play.player,
				nonce: (this.#lastStep?.nonce ?? 0) + 1
			};
		}
	}

	/** Hand a finished (not truncated) game to `onFinished`, once. */
	#reportIfFinished(history: GameHistory, engineBuild: string) {
		const rec = this.#record;
		const s = this.#gameState;
		if (!rec || rec.reported || !s || s.action_needed.type !== 'GameOver' || s.truncated) return;
		rec.reported = true;
		this.finishedHistory = history;
		try {
			this.#onFinished?.({
				clientGameId: rec.clientGameId,
				setup: rec.setup,
				seed: rec.seed,
				rulesRev: history.rules_rev ?? 0,
				engineBuild,
				startedAt: rec.startedAt,
				endedAt: new Date(),
				actions: rec.actions
			});
		} catch (e) {
			console.warn('[history] local game not recorded:', e);
		}
	}

	async commitAction(action: PlayerAction) {
		if (this.#gameId === null || this.#stepping) return;
		this.#stepping = true;
		try {
			const wasm = await loadWasm();
			parseJsonOrThrow<StateResponse>(
				wasm.apply_action(this.#gameId, JSON.stringify(action))
			);
			this.#record?.actions.push(action);
			await this.#refreshAfterAction(action);
		} catch (e) {
			this.#error = e instanceof Error ? e.message : String(e);
		} finally {
			this.#stepping = false;
		}
	}

	async playCard(handIndex: number, mv: Move) {
		await this.commitAction({ type: 'ChooseCard', hand_index: handIndex });
		await this.commitAction({ type: 'PlayMove', mv });
	}

	isLocalHuman(player: number) {
		const side = activeSeatSides(this.#setup)[player];
		return side !== undefined && this.#setup.seats[side].type === 'Human';
	}

	async stepBot() {
		if (this.#gameId === null || this.#stepping || this.gameOver) return;
		const an = this.#gameState?.action_needed;
		if (an?.type !== 'ChooseMove' && an?.type !== 'ChooseCard') return;
		// Whichever seat is up, call its configured strategy. Never play for a
		// human: in pass-and-play the view may not have turned to them yet.
		const side = activeSeatSides(this.#setup)[an.player];
		const seat = side === undefined ? undefined : this.#setup.seats[side];
		if (seat?.type !== 'Bot') return;
		this.#stepping = true;
		try {
			const wasm = await loadWasm();
			const res = parseJsonOrThrow<StateResponse & { action: PlayerAction }>(
				wasm.apply_bot_action(this.#gameId, seat.strategy)
			);
			this.#record?.actions.push(res.action);
			await this.#refreshAfterAction(res.action);
		} catch (e) {
			this.#error = e instanceof Error ? e.message : String(e);
		} finally {
			this.#stepping = false;
		}
	}

	async passFor(seat: number) {
		const an = this.#gameState?.action_needed;
		if (an?.type !== 'ChooseMove') return;
		if (an.player !== seat) return;
		const pass = an.legal_moves.find((m) => m.type === 'Pass');
		if (!pass) return;
		await this.commitAction({ type: 'PlayMove', mv: pass });
	}

	destroy() {
		if (this.#gameId !== null) {
			void loadWasm().then((wasm) => {
				if (this.#gameId !== null) {
					wasm.destroy_interactive_game(this.#gameId);
					this.#gameId = null;
				}
			});
		}
	}
}
