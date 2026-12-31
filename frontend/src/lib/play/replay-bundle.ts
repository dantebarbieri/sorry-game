import type { GameHistory } from '#lib/board/actions.ts';
import type { PlayerView } from './ws-client.ts';

/** Bundle format the server writes for finished online games
 *  (`sorry_core::ReplayBundle`). Bump in lockstep with `REPLAY_FORMAT`. */
export const REPLAY_FORMAT = 1;

export interface ReplaySeat {
	seat: number;
	account_id?: string;
	display_name: string;
	symbol: string;
	bot_strategy?: string;
}

export interface ReplayStep {
	idx: number;
	actor_seat: number;
	action: unknown;
	label: string;
	annotation?: string;
	view_after: PlayerView;
}

export interface ReplayBundle {
	replay_format: number;
	game: 'sorry';
	variant?: string;
	rules_rev: number;
	engine_build: string;
	seed: number;
	header: {
		seats: ReplaySeat[];
		config: Record<string, unknown>;
		outcome: { placements: number[]; truncated: boolean };
	};
	steps: ReplayStep[];
	/** Engine history — feeds the existing `ReplayDrawer` / `HistoryCursor`. */
	history: GameHistory;
}

/** The public copy behind a `/shared/{token}` link (`sorry-server`'s
 *  `shared.rs`). Only the sharer and the bots have their own names in it. */
export interface SharedReplay {
	replay_format: number;
	game: 'sorry';
	rules_rev: number;
	/** The seat of whoever made the link. */
	shared_by: number;
	seats: PublicSeat[];
	history: GameHistory;
}

export type PublicSeat = Omit<ReplaySeat, 'account_id'>;

const SIDE_SYMBOLS = ['Red', 'Blue', 'Yellow', 'Green'];

/** Board color (side index) of each player in a replay. */
export function replaySeatSides(seats: PublicSeat[]): number[] {
	return seats.map((s) => {
		const side = SIDE_SYMBOLS.indexOf(s.symbol);
		return side < 0 ? s.seat : side;
	});
}

/** Whether a bot finished for the person in this seat. The history keeps
 *  who each seat started with. */
export function seatTakenOver(history: GameHistory, seat: PublicSeat): boolean {
	return !!seat.bot_strategy && history.strategy_names?.[seat.seat] === 'Human';
}

/** Validate a decoded bundle. Throws on anything the viewer can't render. */
export function parseReplayBundle(raw: unknown): ReplayBundle {
	if (!raw || typeof raw !== 'object') throw new Error('Replay is not an object');
	const b = raw as Partial<ReplayBundle>;
	if (b.game !== 'sorry') throw new Error(`Not a Sorry! replay (game=${String(b.game)})`);
	if (b.replay_format !== REPLAY_FORMAT) {
		throw new Error(`Unsupported replay format ${String(b.replay_format)}`);
	}
	if (!b.history || !Array.isArray(b.history.turns)) throw new Error('Replay is missing history');
	if (!Array.isArray(b.steps)) throw new Error('Replay is missing steps');
	return b as ReplayBundle;
}

/** Engine rules revision this build can replay (`sorry_core::RULES_REV`). */
export const SUPPORTED_RULES_REV = 2;

/** Whether this build can render `raw` (known game, format and rules). */
export function isSupportedReplay(raw: unknown): boolean {
	if (!raw || typeof raw !== 'object') return false;
	const b = raw as Partial<ReplayBundle>;
	return (
		b.game === 'sorry' && b.replay_format === REPLAY_FORMAT && b.rules_rev === SUPPORTED_RULES_REV
	);
}
