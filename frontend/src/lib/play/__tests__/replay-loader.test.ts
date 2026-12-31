import { describe, expect, it, vi } from 'vitest';
import { loadReplay, loadSharedReplay } from '../replay-loader.ts';
import { REPLAY_FORMAT, SUPPORTED_RULES_REV } from '../replay-bundle.ts';

function bundle(overrides: Record<string, unknown> = {}) {
	return {
		replay_format: REPLAY_FORMAT,
		game: 'sorry',
		rules_rev: SUPPORTED_RULES_REV,
		engine_build: 'test',
		seed: 1,
		header: { seats: [], config: {}, outcome: { placements: [0], truncated: false } },
		steps: [],
		history: { turns: [] },
		...overrides
	};
}

function fakeFetch(status: number, body?: unknown) {
	return vi.fn(async () =>
		new Response(body === undefined ? '' : JSON.stringify(body), { status })
	) as unknown as typeof fetch & ReturnType<typeof vi.fn>;
}

describe('loadReplay (/replay/[id])', () => {
	it('sends the game token and loads a supported bundle', async () => {
		const f = fakeFetch(200, bundle());
		const r = await loadReplay('abc', { base: 'http://x', token: 'tok', fetchImpl: f });
		expect(r.kind).toBe('ok');
		const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit];
		expect(url).toBe('http://x/api/replays/abc');
		expect((init.headers as Record<string, string>).authorization).toBe('Bearer tok');
	});

	it('asks to sign in on 404 without a token when accounts are on', async () => {
		const r = await loadReplay('abc', {
			base: 'http://x',
			accountsEnabled: true,
			fetchImpl: fakeFetch(404)
		});
		expect(r.kind).toBe('sign-in');
	});

	it('reports unavailable on 404 with a token or without accounts', async () => {
		for (const opts of [{ token: 't', accountsEnabled: true }, { accountsEnabled: false }]) {
			const r = await loadReplay('abc', { base: 'http://x', ...opts, fetchImpl: fakeFetch(404) });
			expect(r.kind).toBe('unavailable');
		}
	});

	it('falls back to download for unsupported format or rules', async () => {
		for (const o of [{ replay_format: REPLAY_FORMAT + 1 }, { rules_rev: 1 }]) {
			const r = await loadReplay('abc', { base: 'http://x', fetchImpl: fakeFetch(200, bundle(o)) });
			expect(r.kind).toBe('unsupported');
			if (r.kind === 'unsupported') expect(r.raw).toMatchObject(o);
		}
	});
});

describe('loadSharedReplay (/shared/[token])', () => {
	const copy = (overrides: Record<string, unknown> = {}) => ({
		replay_format: REPLAY_FORMAT,
		game: 'sorry',
		rules_rev: SUPPORTED_RULES_REV,
		shared_by: 0,
		seats: [{ seat: 0, display_name: 'Robin', symbol: 'Red' }],
		history: { turns: [] },
		...overrides
	});
	const load = (status: number, body?: unknown) =>
		loadSharedReplay('tok', { base: 'http://x', fetchImpl: fakeFetch(status, body) });

	it('sends nothing about the visitor', async () => {
		const f = fakeFetch(200, copy());
		const r = await loadSharedReplay('tok', { base: 'http://x', fetchImpl: f });
		expect(r.kind).toBe('ok');
		const [url, init] = f.mock.calls[0] as unknown as [string, RequestInit];
		expect(url).toBe('http://x/api/shared/tok');
		expect(init).toEqual({ cache: 'no-store', credentials: 'omit' });
	});

	it('tells a stopped link from a replay that cannot be played', async () => {
		expect(await load(404)).toEqual({ kind: 'stopped' });
		expect(await load(422)).toEqual({ kind: 'unsupported', data: false });
		for (const o of [{ rules_rev: 99 }, { replay_format: 99 }, { seats: [] }, { history: {} }]) {
			expect(await load(200, copy(o))).toEqual({ kind: 'unsupported', data: true });
		}
	});

	it('offers to try again after anything else', async () => {
		for (const status of [429, 500, 502]) expect((await load(status)).kind).toBe('error');
		expect((await load(200)).kind).toBe('error');
	});
});
