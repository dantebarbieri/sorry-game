import { describe, expect, it, vi } from 'vitest';
import {
	backoffMs,
	buildSubmission,
	KEY_PREFIX,
	LocalHistoryQueue,
	MAX_QUEUED,
	type FinishedLocalGame,
	type SignedIn
} from '../local-history.ts';
import type { PlaySetup } from '../types.ts';

class MemStorage {
	map = new Map<string, string>();
	get length() {
		return this.map.size;
	}
	key(i: number) {
		return [...this.map.keys()][i] ?? null;
	}
	getItem(k: string) {
		return this.map.get(k) ?? null;
	}
	setItem(k: string, v: string) {
		this.map.set(k, v);
	}
	removeItem(k: string) {
		this.map.delete(k);
	}
}

const vsBots: PlaySetup = {
	rules: 'Standard',
	seats: [
		{ type: 'Human' },
		{ type: 'Empty' },
		{ type: 'Bot', strategy: 'Greedy' },
		{ type: 'Bot', strategy: 'Sidekick' }
	]
};

function game(id: string, setup: PlaySetup = vsBots): FinishedLocalGame {
	return {
		clientGameId: id,
		setup,
		seed: 42,
		rulesRev: 2,
		engineBuild: 'test',
		startedAt: new Date(1000),
		endedAt: new Date(2000),
		actions: []
	};
}

function setup(opts: {
	kind?: string;
	responses?: (number | 'network')[];
	accountId?: string;
}) {
	const storage = new MemStorage();
	const responses = [...(opts.responses ?? [])];
	const fetch = vi.fn(async (_url: string, _init?: RequestInit) => {
		const r = responses.shift() ?? 200;
		if (r === 'network') throw new TypeError('offline');
		return new Response(
			JSON.stringify(
				r === 200 ? { status: 'stored', local_ref: 'ref', replay_url: '/replay/ref' } : {}
			),
			{ status: r }
		);
	});
	const token = vi.fn(async (_force: boolean) => 'tok');
	let now = 0;
	const who: SignedIn = { accountId: opts.accountId ?? 'acct', kind: opts.kind ?? 'full', token };
	let signedIn: SignedIn | null = who;
	const saved: string[] = [];
	const queue = new LocalHistoryQueue({
		storage,
		fetch: fetch as unknown as typeof globalThis.fetch,
		base: 'http://game',
		now: () => now,
		signedIn: () => signedIn,
		onSaved: (_id, url) => saved.push(url)
	});
	return {
		storage,
		fetch,
		token,
		queue,
		saved,
		advance: (ms: number) => (now += ms),
		signOut: () => (signedIn = null)
	};
}

describe('buildSubmission', () => {
	it('maps engine seats to sides and finds the human seat', () => {
		const sub = buildSubmission(game('g1'))!;
		expect(sub.human_seat).toBe(0);
		expect(sub.record.seats).toEqual([
			{ side: 0 },
			{ side: 2, strategy: 'Greedy' },
			{ side: 3, strategy: 'Sidekick' }
		]);
		expect(sub.started_at).toBe(new Date(1000).toISOString());
	});

	it('skips pass-and-play and bot-only games', () => {
		const hotseat: PlaySetup = {
			rules: 'Standard',
			seats: [{ type: 'Human' }, { type: 'Human' }, { type: 'Empty' }, { type: 'Empty' }]
		};
		expect(buildSubmission(game('g', hotseat))).toBeNull();
		const bots: PlaySetup = {
			rules: 'Standard',
			seats: [
				{ type: 'Bot', strategy: 'Random' },
				{ type: 'Bot', strategy: 'Random' },
				{ type: 'Empty' },
				{ type: 'Empty' }
			]
		};
		expect(buildSubmission(game('g', bots))).toBeNull();
	});
});

describe('LocalHistoryQueue', () => {
	it('persists before sending and removes after success', async () => {
		const t = setup({});
		let storedDuringSend = false;
		t.fetch.mockImplementationOnce(async () => {
			storedDuringSend = t.storage.getItem(KEY_PREFIX + 'g1') !== null;
			return new Response(JSON.stringify({ status: 'stored', replay_url: '/replay/r' }), {
				status: 200
			});
		});
		expect(t.queue.enqueue(buildSubmission(game('g1')))).toBe(true);
		await t.queue.flush();
		expect(storedDuringSend).toBe(true);
		expect(t.queue.list()).toEqual([]);
		expect(t.saved).toEqual(['/replay/r']);
		const [url, init] = t.fetch.mock.calls[0];
		expect(url).toBe('http://game/api/history/local');
		expect((init!.headers as Record<string, string>).authorization).toBe('Bearer tok');
	});

	it('does not queue for guests, logged-out players or pass-and-play', () => {
		expect(setup({ kind: 'guest' }).queue.enqueue(buildSubmission(game('g')))).toBe(false);
		const out = setup({});
		out.signOut();
		expect(out.queue.enqueue(buildSubmission(game('g')))).toBe(false);
		expect(setup({}).queue.enqueue(null)).toBe(false);
	});

	it('drops on 409 and 422', async () => {
		for (const status of [409, 422]) {
			const t = setup({ responses: [status] });
			t.queue.enqueue(buildSubmission(game('g')));
			await t.queue.flush();
			expect(t.queue.list()).toEqual([]);
			expect(t.saved).toEqual([]);
		}
	});

	it('keeps and backs off on network errors, 5xx and 429', async () => {
		for (const r of ['network', 500, 429] as const) {
			const t = setup({ responses: [r, 200] });
			t.queue.enqueue(buildSubmission(game('g')));
			await t.queue.flush();
			const [q] = t.queue.list();
			expect(q.attempts).toBe(1);
			expect(q.next_at).toBe(backoffMs(1));
			// Not due yet: no send.
			await t.queue.flush();
			expect(t.fetch).toHaveBeenCalledTimes(1);
			t.advance(backoffMs(1));
			await t.queue.flush();
			expect(t.queue.list()).toEqual([]);
		}
	});

	it('resends the identical body', async () => {
		const t = setup({ responses: [500, 200] });
		t.queue.enqueue(buildSubmission(game('g')));
		await t.queue.flush();
		await t.queue.flush(true);
		const bodies = t.fetch.mock.calls.map(([, init]) => init!.body);
		expect(bodies).toHaveLength(2);
		expect(bodies[0]).toBe(bodies[1]);
	});

	it('refreshes the token once on 401, then keeps the submission', async () => {
		const t = setup({ responses: [401, 401] });
		t.queue.enqueue(buildSubmission(game('g')));
		await t.queue.flush();
		expect(t.token.mock.calls.map(([force]) => force)).toEqual([false, true]);
		expect(t.queue.list()).toHaveLength(1);

		const ok = setup({ responses: [401, 200] });
		ok.queue.enqueue(buildSubmission(game('g')));
		await ok.queue.flush();
		expect(ok.queue.list()).toEqual([]);
	});

	it('caps the queue, dropping the oldest', async () => {
		const t = setup({ responses: Array(MAX_QUEUED + 5).fill('network') });
		for (let i = 0; i < MAX_QUEUED + 5; i++) {
			t.advance(1);
			t.queue.enqueue(buildSubmission(game(`g${i}`)));
		}
		const ids = t.queue.list().map((q) => q.id);
		expect(ids).toHaveLength(MAX_QUEUED);
		expect(ids[0]).toBe('g5');
	});

	it("only sends the signed-in account's submissions", async () => {
		const t = setup({});
		t.queue.enqueue(buildSubmission(game('g')));
		const other = new LocalHistoryQueue({
			storage: t.storage,
			fetch: t.fetch as unknown as typeof fetch,
			base: 'http://game',
			now: () => 0,
			signedIn: () => ({ accountId: 'someone-else', kind: 'full', token: async () => 'x' })
		});
		await other.flush(true);
		expect(t.fetch).not.toHaveBeenCalled();
		expect(t.queue.list()).toHaveLength(1);
	});
});
