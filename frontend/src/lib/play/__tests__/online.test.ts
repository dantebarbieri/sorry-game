import { describe, expect, it } from 'vitest';
import { parseReplayBundle, REPLAY_FORMAT } from '../replay-bundle.ts';
import { CLOSE_SERVICE_RESTART, reconnectDelayMs } from '../ws-client.ts';

function bundle(overrides: Record<string, unknown> = {}) {
	return {
		replay_format: REPLAY_FORMAT,
		game: 'sorry',
		rules_rev: 2,
		engine_build: 'test',
		seed: 1,
		header: { seats: [], config: {}, outcome: { placements: [0], truncated: false } },
		steps: [],
		history: { turns: [] },
		...overrides
	};
}

describe('parseReplayBundle', () => {
	it('accepts a well-formed bundle', () => {
		expect(parseReplayBundle(bundle()).seed).toBe(1);
	});

	it('rejects other games and formats', () => {
		expect(() => parseReplayBundle(bundle({ game: 'skyjo' }))).toThrow(/Not a Sorry/);
		expect(() => parseReplayBundle(bundle({ replay_format: REPLAY_FORMAT + 1 }))).toThrow(
			/Unsupported replay format/
		);
		expect(() => parseReplayBundle(bundle({ history: undefined }))).toThrow(/history/);
	});
});

describe('reconnectDelayMs', () => {
	it('reconnects quickly after a service restart regardless of attempt', () => {
		expect(reconnectDelayMs(CLOSE_SERVICE_RESTART, 10)).toBeLessThan(1500);
	});

	it('backs off exponentially for other closes, capped at 30s', () => {
		expect(reconnectDelayMs(1006, 0)).toBe(2000);
		expect(reconnectDelayMs(1006, 2)).toBe(8000);
		expect(reconnectDelayMs(1006, 20)).toBe(30_000);
	});
});
