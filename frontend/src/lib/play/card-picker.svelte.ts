import type { Move, PlayerAction } from '#lib/board/actions.ts';
import { onlyPassIsLegal } from '#lib/board/selection.ts';
import type { GameStateView } from '#lib/board/state.ts';
import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';
import type { PlayController, PlaySetup } from './types';

interface Pick {
	/** The state the card was picked in; any newer state drops the pick. */
	state: GameStateView;
	handIndex: number;
	player: number;
	card: string;
	moves: Move[];
}

/**
 * Lets a player pick a card from their hand and change their mind before
 * moving. The pick stays on this device: `gameState` shows it as if it had
 * been played, and the wrapped controller only hears about it with the move.
 */
export class CardPicker implements PlayController {
	#inner: () => PlayController;
	#pick = $state.raw<Pick | null>(null);
	#hand = $state.raw<{ state: GameStateView; moves: Move[][] } | null>(null);
	#current = $derived.by(() => {
		const p = this.#pick;
		return p && p.state === this.#inner().gameState ? p : null;
	});
	#gameState = $derived.by<GameStateView | null>(() => {
		const p = this.#current;
		if (!p) return this.#inner().gameState;
		return {
			...p.state,
			action_needed: {
				type: 'ChooseMove',
				player: p.player,
				card: p.card,
				legal_moves: p.moves
			}
		};
	});

	constructor(inner: () => PlayController) {
		this.#inner = inner;
	}

	/** The game as if the picked card had been played. */
	get gameState() {
		return this.#gameState;
	}
	/** The game itself, with the picked card still in the hand. */
	get handState() {
		return this.#inner().gameState;
	}
	/** Where the picked card sits in the hand. */
	get pickedIndex() {
		return this.#current?.handIndex ?? null;
	}
	/** The picked card can't move, though another card in the hand could. */
	get wastesTurn() {
		const p = this.#current;
		const an = p?.state.action_needed;
		return (
			!!p &&
			an?.type === 'ChooseCard' &&
			an.playable_card_indices.length > 0 &&
			onlyPassIsLegal(p.moves)
		);
	}

	/** What each card in the hand could do, while none is picked. Filled in by
	 *  `readHand`. */
	get handMoves() {
		const h = this.#hand;
		return h && !this.#current && h.state === this.#inner().gameState ? h.moves : null;
	}

	/** Look up the moves for every card the current player holds. */
	async readHand() {
		const state = this.#inner().gameState;
		const an = state?.action_needed;
		if (!state || an?.type !== 'ChooseCard' || this.#hand?.state === state) return;
		const moves = await Promise.all(an.hand.map((c) => this.#movesFor(state, an.player, c)));
		this.#hand = { state, moves };
	}

	async #movesFor(state: GameStateView, player: number, card: string): Promise<Move[]> {
		const wasm = await loadWasm();
		return parseJsonOrThrow<Move[]>(
			wasm.get_legal_moves(
				JSON.stringify({
					rules: this.#inner().setup.rules,
					seats: state.seat_sides,
					pawn_positions: state.pawn_positions,
					player,
					card
				})
			)
		);
	}

	/** Pick a card, or put it back if it's already picked. */
	async pick(handIndex: number) {
		const inner = this.#inner();
		const state = inner.gameState;
		const an = state?.action_needed;
		if (!state || inner.stepping || an?.type !== 'ChooseCard') return;
		if (this.pickedIndex === handIndex) {
			this.#pick = null;
			return;
		}
		const card = an.hand[handIndex];
		if (card === undefined) return;
		const moves = await this.#movesFor(state, an.player, card);
		this.#pick = { state, handIndex, player: an.player, card, moves };
	}

	get geometry() {
		return this.#inner().geometry;
	}
	get lastStep() {
		return this.#inner().lastStep;
	}
	get error() {
		return this.#inner().error;
	}
	get stepping() {
		return this.#inner().stepping;
	}
	get gameOver() {
		return this.#inner().gameOver;
	}
	get setup() {
		return this.#inner().setup;
	}

	async commitAction(action: PlayerAction) {
		const p = this.#current;
		if (p && action.type === 'PlayMove') await this.playCard(p.handIndex, action.mv);
		else await this.#inner().commitAction(action);
	}
	playCard(handIndex: number, mv: Move) {
		return this.#inner().playCard(handIndex, mv);
	}
	async passFor(seat: number) {
		const p = this.#current;
		if (!p) return this.#inner().passFor(seat);
		const pass = p.moves.find((m) => m.type === 'Pass');
		if (pass && p.player === seat) await this.playCard(p.handIndex, pass);
	}
	isLocalHuman(player: number) {
		return this.#inner().isLocalHuman(player);
	}
	stepBot() {
		return this.#inner().stepBot();
	}
	newGame(setup?: PlaySetup) {
		return this.#inner().newGame(setup);
	}
}
