import type { BoardGeometry } from '#lib/board/geometry.ts';
import type { GameStateView } from '#lib/board/state.ts';
import type { Move, PlayerAction } from '#lib/board/actions.ts';
import type { StepCommand } from '#lib/board/BoardCanvas.svelte';

/** A rules name; see `rules-name.ts`. */
export type Ruleset = string;

export type SeatKind =
	| { type: 'Human' }
	/** `takenOver`: the bot is finishing for a person who left, `name`. */
	| { type: 'Bot'; strategy: string; name?: string; takenOver?: boolean }
	| { type: 'Empty' };

export interface PlaySetup {
	rules: Ruleset;
	/** Always length 4, one per board color (Red, Blue, Yellow, Green).
	 *  Empty entries are skipped so the user can run e.g. a 2-player
	 *  Red/Yellow game. Order within the array maps 1:1 to color. */
	seats: SeatKind[];
}

/** Which seat the local device is currently rendering for.
 *  `null` = observer (no human control). */
export type ViewerSeat = number | null;

export const PLAYER_NAMES = ['Red', 'Blue', 'Yellow', 'Green'] as const;
export const PLACEMENT_ORDINAL = ['1st', '2nd', '3rd', '4th'] as const;

export const DEFAULT_SETUP: PlaySetup = {
	rules: 'Standard',
	seats: [
		{ type: 'Human' },
		{ type: 'Bot', strategy: 'Random' },
		{ type: 'Bot', strategy: 'Random' },
		{ type: 'Bot', strategy: 'Random' }
	]
};

/** Compute the set of playing seat indices (colors) from a setup in
 *  canonical order. Empty seats are dropped. The resulting array is
 *  the `seats` value sent to the engine's `create_interactive_game`. */
export function activeSeatSides(setup: PlaySetup): number[] {
	const sides: number[] = [];
	for (let i = 0; i < setup.seats.length; i++) {
		if (setup.seats[i].type !== 'Empty') sides.push(i);
	}
	return sides;
}

/**
 * Shared controller contract. `LocalController` drives the WASM interactive
 * game in-memory; a future `OnlineController` will satisfy the same shape
 * but forward actions over WebSocket. The interactive UI components only
 * depend on this interface.
 */
export interface PlayController {
	readonly geometry: BoardGeometry | null;
	readonly gameState: GameStateView | null;
	readonly lastStep: StepCommand | undefined;
	readonly error: string | null;
	readonly stepping: boolean;
	readonly gameOver: boolean;
	readonly setup: PlaySetup;

	/** Whether `player` is a person playing on this device (pass-and-play). */
	isLocalHuman(player: number): boolean;

	commitAction(action: PlayerAction): Promise<void>;
	/** Play a card from the hand and make its move. */
	playCard(handIndex: number, mv: Move): Promise<void>;
	stepBot(): Promise<void>;
	newGame(setup?: PlaySetup): Promise<void>;
	/** Convenience — commit a Pass for the given seat, if Pass is legal and
	 *  it's that seat's turn. No-op otherwise. */
	passFor(seat: number): Promise<void>;
}
