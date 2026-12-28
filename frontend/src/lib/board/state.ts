import type { SpaceId } from './geometry';
import type { ActionNeeded, TurnRecord } from './actions';

/**
 * Minimal state shape consumed by the renderer. A subset of the Rust-side
 * `InteractiveGameState` / `PlayerView` — only what the renderer needs to
 * place pawns. Later phases expand this for animation and HUD hooks.
 */
export interface GameStateView {
	num_players: number;
	/** `pawn_positions[playerIdx][pawnIdx]` = current `SpaceId`. */
	pawn_positions: SpaceId[][];
	current_player: number;
	turn_count: number;
	/** Card currently drawn by the current player (null between turns). */
	drawn_card: string | null;
	/** Number of cards remaining in the face-down deck. */
	deck_remaining: number;
	/** Discard pile, oldest → newest; last element is the card most recently played. */
	discard: string[];
	/** Players who have finished, in order. See `isGameOver` for the end. */
	winners: number[];
	truncated: boolean;
	/**
	 * The turn currently being assembled. Actions accumulate here during
	 * an extra-turn chain (e.g. after playing a 2) and only move into
	 * `history.turns` once the turn finally ends. Consult this when
	 * hunting for the most recent `Play` — the finalized history alone
	 * will miss a just-played 2-card.
	 */
	current_turn: TurnRecord | null;
	action_needed: ActionNeeded;
	/** Engine-player → board-side (color) mapping. `seat_sides[p]` gives
	 *  the palette index for player `p`'s pawns. Defaults to identity
	 *  `[0, 1, 2, 3]` when the engine doesn't emit it (older payloads). */
	seat_sides?: number[];
	/** Cards held by each player in Holding Grudges; null when hidden. */
	hands?: (string[] | null)[];
}

/** Whether the game has ended. In Play Out, `winners` fills up as players
 *  finish while the rest play on, so it can't tell you this. */
export function isGameOver(state: GameStateView): boolean {
	return state.action_needed.type === 'GameOver';
}

/** Whether nothing on the table moved between two states, as when a player
 *  picks a card from their hand but hasn't played it yet. */
export function sameTable(a: GameStateView, b: GameStateView): boolean {
	return (
		a.deck_remaining === b.deck_remaining &&
		a.discard.length === b.discard.length &&
		a.winners.length === b.winners.length &&
		JSON.stringify(a.pawn_positions) === JSON.stringify(b.pawn_positions)
	);
}
