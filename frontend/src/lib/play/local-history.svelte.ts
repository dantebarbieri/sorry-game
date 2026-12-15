// Browser wiring for the local-game history queue (see `local-history.ts`).

import { accounts } from './accounts.svelte.ts';
import { DEFAULT_SERVER_URL } from './rest-client.ts';
import {
	buildSubmission,
	LocalHistoryQueue,
	type FinishedLocalGame,
	type SignedIn
} from './local-history.ts';

let saved = $state.raw<{ id: string; url: string } | null>(null);

export const localHistory = {
	/** The latest local game the server confirmed, for the quiet
	 *  "Saved to your history" link. */
	get saved() {
		return saved;
	}
};

function signedIn(): SignedIn | null {
	const client = accounts.client;
	const account = client?.getState().account;
	if (!client || !account) return null;
	return {
		accountId: account.id,
		kind: account.kind,
		token: (force) => client.getToken('game', force)
	};
}

let queue: LocalHistoryQueue | null = null;

function getQueue(): LocalHistoryQueue | null {
	if (typeof window === 'undefined') return null;
	try {
		queue ??= new LocalHistoryQueue({
			storage: window.localStorage,
			fetch: (...args) => window.fetch(...args),
			base: DEFAULT_SERVER_URL,
			now: () => Date.now(),
			signedIn,
			onSaved: (id, url) => (saved = { id, url })
		});
	} catch {
		return null;
	}
	return queue;
}

/** Record a finished local game. Never blocks or throws; does nothing for
 *  guests, logged-out players and pass-and-play. */
export function submitLocalGame(game: FinishedLocalGame) {
	saved = null;
	const q = getQueue();
	if (!q) return;
	try {
		if (q.enqueue(buildSubmission(game))) void q.flush();
	} catch (e) {
		console.warn('[history] could not queue local game:', e);
	}
}

/** Retry queued submissions on load, sign-in, `online` and when the tab
 *  becomes visible. Returns a cleanup function. */
export function installLocalHistory(): () => void {
	const q = getQueue();
	if (!q) return () => {};
	const onOnline = () => void q.flush(true);
	const onVisible = () => {
		if (document.visibilityState === 'visible') void q.flush();
	};
	window.addEventListener('online', onOnline);
	document.addEventListener('visibilitychange', onVisible);
	return () => {
		window.removeEventListener('online', onOnline);
		document.removeEventListener('visibilitychange', onVisible);
	};
}

/** Flush whenever the signed-in account changes (page load, sign-in). */
export function watchAccount(): () => void {
	const client = accounts.client;
	const q = getQueue();
	if (!client || !q) return () => {};
	let last: string | null = null;
	const check = () => {
		const id = client.getState().account?.id ?? null;
		if (id && id !== last) void q.flush(true);
		last = id;
	};
	check();
	return client.subscribe(check);
}
