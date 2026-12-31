import { afterEach, describe, expect, it, vi } from 'vitest';
import { isSignedOut } from '../accounts.svelte.ts';
import { parseReplayBundle, REPLAY_FORMAT, seatTakenOver } from '../replay-bundle.ts';
import {
	CLOSE_REVOKED,
	CLOSE_SERVICE_RESTART,
	RoomWsClient,
	reconnectDelayMs,
	watchableReplay,
	type RoomLobbyState
} from '../ws-client.ts';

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

class FakeSocket {
	static OPEN = 1;
	static instances: FakeSocket[] = [];
	readyState = 0;
	sent: string[] = [];
	onopen: (() => unknown) | null = null;
	onclose: ((ev: { code: number; reason: string }) => void) | null = null;
	onmessage = null;
	onerror = null;
	constructor(public url: string) {
		FakeSocket.instances.push(this);
	}
	send(data: string) {
		this.sent.push(data);
	}
	close() {}
	async open() {
		this.readyState = FakeSocket.OPEN;
		await this.onopen?.();
	}
}

describe('RoomWsClient accounts', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
		vi.useRealTimers();
		FakeSocket.instances = [];
	});

	it('sends Hello as the first frame when a token is available', async () => {
		vi.stubGlobal('WebSocket', FakeSocket);
		const ws = new RoomWsClient({
			url: 'ws://x',
			onMessage: () => {},
			heartbeatMs: 0,
			helloToken: async () => 'tok'
		});
		ws.connect();
		await vi.waitFor(() => expect(FakeSocket.instances).toHaveLength(1));
		await FakeSocket.instances[0].open();
		expect(FakeSocket.instances[0].sent).toEqual([JSON.stringify({ type: 'Hello', token: 'tok' })]);
	});

	it('keeps trying through an outage, but stops when signed out', async () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', FakeSocket);
		const signedOut = Object.assign(new Error('Sign in'), { code: 'signed_out' });
		const helloToken = vi
			.fn<() => Promise<string>>()
			.mockRejectedValueOnce(new Error('down'))
			.mockResolvedValueOnce('tok')
			.mockRejectedValue(signedOut);
		const ws = new RoomWsClient({
			url: 'ws://x',
			onMessage: () => {},
			heartbeatMs: 0,
			helloToken,
			onNoToken: (e) => !isSignedOut(e)
		});
		ws.connect();
		ws.wake();
		await vi.advanceTimersByTimeAsync(0);
		expect(helloToken).toHaveBeenCalledTimes(1);
		expect(FakeSocket.instances).toHaveLength(0);
		await vi.advanceTimersByTimeAsync(5000);
		expect(FakeSocket.instances).toHaveLength(1);

		FakeSocket.instances[0].onclose?.({ code: 1006, reason: '' });
		await vi.advanceTimersByTimeAsync(120_000);
		expect(helloToken).toHaveBeenCalledTimes(3);
		expect(FakeSocket.instances).toHaveLength(1);
	});

	it('stops reconnecting on an auth close', async () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', FakeSocket);
		const onAuthClose = vi.fn();
		const ws = new RoomWsClient({ url: 'ws://x', onMessage: () => {}, heartbeatMs: 0, onAuthClose });
		ws.connect();
		FakeSocket.instances[0].onclose?.({ code: CLOSE_REVOKED, reason: 'revoked' });
		vi.advanceTimersByTime(60_000);
		expect(onAuthClose).toHaveBeenCalledWith(CLOSE_REVOKED, 'revoked');
		expect(FakeSocket.instances).toHaveLength(1);
	});
});

describe('watchableReplay', () => {
	const lobby = (last_replay_seats?: number[]) =>
		({ last_replay_ref: 'ref', last_replay_seats }) as RoomLobbyState;

	it("is not offered to someone the server won't show it to", () => {
		expect(watchableReplay(lobby([0]), 0)).toBe('ref');
		expect(watchableReplay(lobby([0]), 1)).toBeNull();
		expect(watchableReplay(lobby([0]), null)).toBeNull();
	});

	it('is offered to everyone after a game without accounts', () => {
		expect(watchableReplay(lobby(), 1)).toBe('ref');
		expect(watchableReplay(lobby(), null)).toBe('ref');
		expect(watchableReplay(null, 1)).toBeNull();
	});
});

describe('seatTakenOver', () => {
	it('is true only for a bot in a seat a person started in', () => {
		const b = parseReplayBundle(
			bundle({ history: { turns: [], strategy_names: ['Human', 'Human', 'Greedy'] } })
		);
		const at = (seat: number, bot_strategy?: string) =>
			seatTakenOver(b.history, { seat, display_name: 'Dana', symbol: 'Red', bot_strategy });
		expect(at(0)).toBe(false);
		expect(at(1, 'Greedy')).toBe(true);
		expect(at(2, 'Greedy')).toBe(false);
	});
});
