import { expect, it } from 'vitest';
import { trend, type Review } from '../review.ts';

const game = {
	ref: '12345678-abcd-1234-5678-123456789012',
	seats: [{ seat: 1, account_id: 'me' }, { seat: 0, account_id: 'bot', bot_strategy: 'Greedy' }]
};
const report: Review = {
	analyzer: 'sorry-2', draws: 40, playable: 19, expected: 20, choices: Array(14), elo: [1400, 1200, 1500]
};

it('sends only the signed-in human seat summary for a private history UUID', () => {
	expect(trend(game, 'me', [report, report])).toEqual({
		ref: game.ref,
		body: { seat: 1, version: 'sorry-2', decisions: 14, rating: 1400, lower: 1200, upper: 1500 }
	});
});

it('skips shared, foreign, anonymous, bot and insufficient reviews', () => {
	for (const id of [undefined, 'bot', 'other']) expect(trend(game, id, [report, report])).toBeUndefined();
	expect(trend(undefined, 'me', [report, report])).toBeUndefined();
	expect(trend({ ...game, ref: 'oops' }, 'me', [report, report])).toBeUndefined();
	expect(trend(game, 'me', [report, { ...report, elo: null }])).toBeUndefined();
	expect(trend(game, 'me', [report, { ...report, analyzer: 'sorry-1' }])).toBeUndefined();
});
