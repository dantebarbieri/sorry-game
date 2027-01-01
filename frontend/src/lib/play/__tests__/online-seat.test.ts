import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('#lib/wasm.ts', () => ({
	loadWasm: async () => ({ get_board_geometry: () => '{}' }),
	parseJsonOrThrow: (s: string) => JSON.parse(s)
}));

import { OnlineController } from '../online-controller.svelte.ts';
import { loadSession, saveSession, type Session } from '../session.ts';

class FakeSocket {
	static OPEN = 1;
	static instances: FakeSocket[] = [];
	readyState = 0;
	sent: string[] = [];
	onopen: (() => unknown) | null = null;
	onclose: ((ev: { code: number; reason: string }) => void) | null = null;
	onmessage: ((ev: { data: string }) => void) | null = null;
	onerror = null;
	constructor(public url: string) {
		FakeSocket.instances.push(this);
	}
	send(data: string) {
		this.sent.push(data);
	}
	close() {}
	receive(msg: unknown) {
		this.onmessage?.({ data: JSON.stringify(msg) });
	}
}

function memoryStorage() {
	const map = new Map<string, string>();
	return {
		getItem: (k: string) => map.get(k) ?? null,
		setItem: (k: string, v: string) => void map.set(k, v),
		removeItem: (k: string) => void map.delete(k)
	};
}

const lobby = (creator: number) => ({
	room_code: 'ABCD',
	phase: 'lobby',
	players: [],
	spectators: [],
	num_players: 4,
	rules: 'Standard',
	creator,
	available_strategies: [],
	available_rules: [],
	idle_timeout_secs: null,
	turn_timer_secs: null,
	last_winners: []
});

const hostSession: Session = {
	baseUrl: 'http://x',
	code: 'ABCD',
	token: 'tok',
	role: 'player',
	index: 0
};

async function connected(session: Session) {
	const c = new OnlineController();
	await c.connect(session);
	await vi.waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
	return { c, sock: FakeSocket.instances.at(-1)! };
}

const isHost = (c: OnlineController) =>
	c.role === 'player' && c.lobby !== null && c.viewer === c.lobby.creator;

describe('online seat', () => {
	beforeEach(() => {
		vi.stubGlobal('WebSocket', FakeSocket);
		vi.stubGlobal('sessionStorage', memoryStorage());
	});
	afterEach(() => {
		vi.unstubAllGlobals();
		FakeSocket.instances = [];
	});

	it('host keeps host controls after changing color, and after a reload', async () => {
		saveSession(hostSession);
		const { c, sock } = await connected(hostSession);
		sock.receive({ type: 'RoomState', state: lobby(0) });
		sock.receive({ type: 'YourSeat', player_index: 0 });
		expect(isHost(c)).toBe(true);

		c.takeSlot(2);
		sock.receive({ type: 'YourSeat', player_index: 2 });
		sock.receive({ type: 'RoomState', state: lobby(2) });
		expect(c.viewer).toBe(2);
		expect(isHost(c)).toBe(true);
		expect(loadSession()?.index).toBe(2);
		c.disconnect();

		// Reload: even a stale saved seat is corrected by the server.
		saveSession(hostSession);
		const reloaded = await connected(loadSession()!);
		reloaded.sock.receive({ type: 'RoomState', state: lobby(2) });
		reloaded.sock.receive({ type: 'YourSeat', player_index: 2 });
		expect(isHost(reloaded.c)).toBe(true);
		expect(loadSession()?.index).toBe(2);
		reloaded.c.disconnect();
	});

	it('a spectator who takes a seat reconnects as that player', async () => {
		const spectator: Session = { ...hostSession, role: 'spectator', index: 0 };
		saveSession(spectator);
		const { c, sock } = await connected(spectator);
		sock.receive({ type: 'Error', code: 'role_changed', message: 'Reconnect to play.' });
		await vi.waitFor(() => expect(FakeSocket.instances.length).toBe(2));
		expect(c.role).toBe('player');
		FakeSocket.instances[1].receive({ type: 'YourSeat', player_index: 3 });
		expect(c.viewer).toBe(3);
		expect(loadSession()).toMatchObject({ role: 'player', index: 3 });
		c.disconnect();
	});
});
