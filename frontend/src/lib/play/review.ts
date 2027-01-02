import type { PlayRecord } from '#lib/board/actions.ts';
import type { ReplaySeat } from './replay-bundle.ts';

export interface PrivateGame {
	ref: string;
	seats: Pick<ReplaySeat, 'seat' | 'account_id' | 'bot_strategy'>[];
}

export interface Evaluation {
	play: PlayRecord;
	progress: number;
	setback: number;
	bonus: number;
}

export const marks = { Brilliant: '◆', Great: '★', Best: '✓', Close: '≈', Inaccuracy: '?!', Mistake: '?', Blunder: '??' };
export type Grade = keyof typeof marks;
export const grades = Object.keys(marks) as Grade[];

export interface Review {
	analyzer?: string;
	draws: number;
	playable: number;
	expected: number;
	choices: {
		grade?: Grade | null;
		index: number;
		played: Evaluation;
		alternative: Evaluation;
		best: boolean;
		grandmaster?: { play: PlayRecord; matched: boolean };
	}[];
	elo: [number, number, number] | null;
}

export function trend(game: PrivateGame | undefined, account: string | undefined, reports: Review[]) {
	if (!game || !account || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(game.ref)) return;
	const seat = game.seats.find(s => s.account_id === account && !s.bot_strategy)?.seat;
	if (seat === undefined || !Number.isInteger(seat)) return;
	const report = reports[seat];
	if (!report?.elo || report.analyzer !== 'sorry-2' || !report.choices.length) return;
	const [rating, lower, upper] = report.elo;
	return {
		ref: game.ref,
		body: { seat, version: report.analyzer, decisions: report.choices.length, rating, lower, upper }
	};
}
