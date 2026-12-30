import { describe, expect, it } from 'vitest';
import type { Move } from '../actions';
import { landingLabels, landings } from '../selection';

const split = (pa: number, a: number, toA: number, pb: number, toB: number): Move => ({
	type: 'SplitSeven',
	first: { pawn: pa, steps: a, to: toA },
	second: { pawn: pb, steps: 7 - a, to: toB }
});

describe('landings', () => {
	it('counts forward and backward moves, but not leaving Start or swaps', () => {
		const list = landings(
			[
				{ type: 'Advance', pawn: 0, card_value: 10, to: 20 },
				{ type: 'Retreat', pawn: 0, card_value: 1, to: 9 },
				{ type: 'StartPawn', pawn: 1, to: 4 },
				{ type: 'SwapEleven', my_pawn: 0, their_player: 1, their_pawn: 2 },
				{ type: 'Pass' }
			],
			[[], [0, 0, 33, 0]]
		);
		expect(list.map((l) => [l.pawn, l.space, l.steps])).toEqual([
			[0, 20, 10],
			[0, 9, -1],
			[1, 4, null],
			[0, 33, null]
		]);
		expect([...landingLabels(list)]).toEqual([
			[20, '10'],
			[9, '−1']
		]);
	});

	it('lists every split distance, then only what finishes the split', () => {
		const moves: Move[] = [
			{ type: 'Advance', pawn: 0, card_value: 7, to: 17 },
			split(0, 3, 13, 1, 16),
			split(1, 4, 16, 0, 13),
			split(0, 1, 11, 1, 18),
			split(0, 1, 11, 2, 26)
		];
		expect(landings(moves, []).map((l) => [l.pawn, l.steps])).toEqual([
			[0, 7],
			[0, 3],
			[1, 4],
			[0, 1]
		]);
		expect(landings(moves, []).map((l) => l.split)).toEqual([false, true, true, true]);
		const second = landings(moves, [], { pawn: 0, steps: 1, to: 11 });
		expect(second.map((l) => [l.pawn, l.space, l.steps])).toEqual([
			[1, 18, 6],
			[2, 26, 6]
		]);
	});

	it('shows both distances when two pawns reach the same space', () => {
		const labels = landingLabels([
			{ pawn: 1, space: 15, steps: 5, split: false },
			{ pawn: 0, space: 15, steps: 2, split: false },
			{ pawn: 2, space: 15, steps: 5, split: false }
		]);
		expect(labels.get(15)).toBe('2/5');
	});
});
