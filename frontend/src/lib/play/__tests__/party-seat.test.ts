import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PartySeatKeeper } from '../party-seat.ts';
import { RoomWsClient, WAKE_TIMEOUT_MS } from '../ws-client.ts';

class FakeSocket {
	static OPEN = 1;
	static instances: FakeSocket[] = [];
	static get last() {
		return FakeSocket.instances[FakeSocket.instances.length - 1];
	}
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
	open() {
		this.readyState = FakeSocket.OPEN;
		this.onopen?.();
	}
	drop() {
		this.readyState = 3;
		this.onclose?.({ code: 1006, reason: '' });
	}
}

/** A page in a party lobby, wired like the online controller. */
function openRoom() {
	const net = { online: true, active: true };
	const seatLost = vi.fn();
	const party = new PartySeatKeeper({
		active: () => net.active,
		serverAnswers: async () => net.online,
		wake: () => ws.wake(),
		onSeated: () => {},
		onSeatLost: seatLost
	});
	const ws = new RoomWsClient({
		url: 'ws://x',
		onMessage: () => {},
		heartbeatMs: 0,
		onConnectFailed: () => void party.connectFailed()
	});
	ws.connect();
	FakeSocket.last.open();
	return { net, seatLost, party, ws };
}

describe('returning to a party', () => {
	let doc: EventTarget & { visibilityState: string };
	let win: EventTarget;
	const show = (visibilityState: string) => {
		doc.visibilityState = visibilityState;
		doc.dispatchEvent(new Event('visibilitychange'));
	};
	const minutes = (n: number) => vi.advanceTimersByTimeAsync(n * 60_000);

	beforeEach(() => {
		vi.useFakeTimers();
		doc = Object.assign(new EventTarget(), { visibilityState: 'visible' });
		win = new EventTarget();
		vi.stubGlobal('document', doc);
		vi.stubGlobal('window', win);
		vi.stubGlobal('WebSocket', FakeSocket);
		FakeSocket.instances = [];
	});
	afterEach(() => {
		vi.unstubAllGlobals();
		vi.useRealTimers();
	});

	it('rejoins when shown again after the seat was released', async () => {
		const { seatLost } = openRoom();
		show('hidden');
		FakeSocket.last.drop();
		await minutes(11);
		FakeSocket.last.drop();
		await vi.advanceTimersByTimeAsync(0);
		expect(seatLost).not.toHaveBeenCalled();

		show('visible');
		FakeSocket.last.drop();
		await vi.advanceTimersByTimeAsync(0);
		expect(seatLost).toHaveBeenCalledTimes(1);
	});

	it('waits for the network, then rejoins once', async () => {
		const { net, seatLost } = openRoom();
		net.online = false;
		FakeSocket.last.drop();
		await minutes(1);
		FakeSocket.last.drop();
		await minutes(11);
		expect(seatLost).not.toHaveBeenCalled();

		net.online = true;
		win.dispatchEvent(new Event('online'));
		FakeSocket.last.drop();
		await minutes(1);
		FakeSocket.last.drop();
		await minutes(1);
		expect(seatLost).toHaveBeenCalledTimes(1);
	});

	it('reconnects at once, without rejoining, while the seat is still held', async () => {
		const { seatLost } = openRoom();
		show('hidden');
		FakeSocket.last.drop();
		show('visible');
		expect(FakeSocket.instances).toHaveLength(2);
		FakeSocket.last.open();
		await minutes(1);
		expect(FakeSocket.instances).toHaveLength(2);
		expect(seatLost).not.toHaveBeenCalled();
	});

	it('replaces a socket that died silently, but keeps one that answers', async () => {
		openRoom();
		show('visible');
		FakeSocket.last.onmessage?.({ data: '{"type":"Pong"}' });
		await vi.advanceTimersByTimeAsync(WAKE_TIMEOUT_MS);
		expect(FakeSocket.instances).toHaveLength(1);

		show('visible');
		await vi.advanceTimersByTimeAsync(WAKE_TIMEOUT_MS);
		expect(FakeSocket.instances).toHaveLength(2);
	});

	it('replaces a connection attempt that hangs', async () => {
		openRoom();
		show('hidden');
		FakeSocket.last.drop();
		await minutes(11);
		const hung = FakeSocket.instances.length;
		show('visible');
		await vi.advanceTimersByTimeAsync(WAKE_TIMEOUT_MS);
		expect(FakeSocket.instances).toHaveLength(hung + 1);
	});

	it('does not take a seat from a background tab or behind a local game', () => {
		const { net, party, seatLost } = openRoom();
		show('hidden');
		party.seatLost();
		net.active = false;
		show('visible');
		expect(seatLost).not.toHaveBeenCalled();
		net.active = true;
		show('visible');
		expect(seatLost).toHaveBeenCalledTimes(1);
	});

	it('stops once the player leaves', () => {
		const { party, seatLost } = openRoom();
		party.dispose();
		party.seatLost();
		show('visible');
		expect(seatLost).not.toHaveBeenCalled();
	});
});
