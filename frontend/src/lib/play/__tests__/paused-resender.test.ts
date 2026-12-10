import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PausedResender, type CommitMessage } from '../paused-resender.ts';

describe('PausedResender', () => {
	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	function setup() {
		const sent: CommitMessage[] = [];
		const updating: boolean[] = [];
		const r = new PausedResender(
			(m) => sent.push(m),
			(u) => updating.push(u)
		);
		return { r, sent, updating };
	}

	const action: CommitMessage = {
		type: 'Action',
		action: { type: 'DrawCard' } as unknown as Extract<CommitMessage, { type: 'Action' }>['action']
	};

	it('resends the pending action after a Paused reply until the game moves on', () => {
		const { r, sent, updating } = setup();
		r.send(action);
		expect(sent).toHaveLength(1);

		r.paused(1000);
		expect(updating).toEqual([true]);
		vi.advanceTimersByTime(999);
		expect(sent).toHaveLength(1);
		vi.advanceTimersByTime(1);
		expect(sent).toEqual([action, action]);

		// Still paused: retry again.
		r.paused(1000);
		vi.advanceTimersByTime(1000);
		expect(sent).toHaveLength(3);

		// Accepted: no further resends.
		r.settled();
		expect(updating.at(-1)).toBe(false);
		r.paused(1000);
		vi.advanceTimersByTime(5000);
		expect(sent).toHaveLength(3);
	});

	it('settling cancels a scheduled resend', () => {
		const { r, sent } = setup();
		r.send({ type: 'StartGame' });
		r.paused(1000);
		r.settled();
		vi.advanceTimersByTime(5000);
		expect(sent).toHaveLength(1);
	});
});
