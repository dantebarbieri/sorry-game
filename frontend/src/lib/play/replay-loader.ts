// Loads a finished online game's replay for `/replay/{local_ref}`.
//
// `GET /api/replays/{ref}` answers 404 for live games, unknown refs and,
// when any human seat had an account, for anyone who is not one of those
// accounts (sent as `Authorization: Bearer <game token>`).

import {
	isSupportedReplay,
	parseReplayBundle,
	type ReplayBundle,
	type SharedReplay
} from './replay-bundle.ts';
import { DEFAULT_SERVER_URL } from './rest-client.ts';

export type ReplayLoad =
	| { kind: 'ok'; bundle: ReplayBundle }
	/** 404 without a token while accounts are enabled: may be an account game. */
	| { kind: 'sign-in' }
	/** Recorded by a build this one can't render; offer the raw JSON. */
	| { kind: 'unsupported'; raw: unknown }
	| { kind: 'unavailable' }
	| { kind: 'error'; message: string };

export interface LoadOptions {
	base?: string;
	token?: string | null;
	accountsEnabled?: boolean;
	fetchImpl?: typeof fetch;
}

export async function loadReplay(ref: string, opts: LoadOptions = {}): Promise<ReplayLoad> {
	const base = opts.base ?? DEFAULT_SERVER_URL;
	const doFetch = opts.fetchImpl ?? fetch;
	const headers: Record<string, string> = {};
	if (opts.token) headers['authorization'] = `Bearer ${opts.token}`;
	let res: Response;
	try {
		res = await doFetch(`${base}/api/replays/${encodeURIComponent(ref)}`, { headers });
	} catch (e) {
		return { kind: 'error', message: e instanceof Error ? e.message : String(e) };
	}
	if (res.status === 404) {
		return !opts.token && opts.accountsEnabled ? { kind: 'sign-in' } : { kind: 'unavailable' };
	}
	if (!res.ok) return { kind: 'error', message: `Server answered ${res.status}` };
	let raw: unknown;
	try {
		raw = await res.json();
	} catch {
		return { kind: 'unavailable' };
	}
	if (!isSupportedReplay(raw)) return { kind: 'unsupported', raw };
	try {
		return { kind: 'ok', bundle: parseReplayBundle(raw) };
	} catch {
		return { kind: 'unsupported', raw };
	}
}

export type SharedLoad =
	| { kind: 'ok'; replay: SharedReplay }
	/** Turned off, never existed, or the sharer's account is gone. */
	| { kind: 'stopped' }
	/** `data`: the server could read it, but this page can't play it. */
	| { kind: 'unsupported'; data: boolean }
	| { kind: 'error'; message: string };

/** Where a program finds the data behind a public link. */
export function sharedReplayUrl(token: string, base = DEFAULT_SERVER_URL): string {
	return `${base}/api/shared/${encodeURIComponent(token)}`;
}

/** Loads the public copy behind a link. Says nothing about who is asking. */
export async function loadSharedReplay(
	token: string,
	opts: Pick<LoadOptions, 'base' | 'fetchImpl'> = {}
): Promise<SharedLoad> {
	let res: Response;
	try {
		res = await (opts.fetchImpl ?? fetch)(sharedReplayUrl(token, opts.base), {
			cache: 'no-store',
			credentials: 'omit'
		});
	} catch {
		return {
			kind: 'error',
			message: 'The server cannot be reached. Check your connection and try again.'
		};
	}
	if (res.status === 404) return { kind: 'stopped' };
	if (res.status === 422) return { kind: 'unsupported', data: false };
	if (res.status === 429) {
		return { kind: 'error', message: 'Too many tries. Please wait a few minutes.' };
	}
	const raw: unknown = res.ok ? await res.json().catch(() => null) : null;
	if (!raw) return { kind: 'error', message: 'The replay could not be loaded. Please try again.' };
	const replay = raw as Partial<SharedReplay>;
	const complete = Array.isArray(replay.history?.turns) && replay.seats?.[replay.shared_by ?? -1];
	if (!isSupportedReplay(raw) || !complete) return { kind: 'unsupported', data: true };
	return { kind: 'ok', replay: raw as SharedReplay };
}
