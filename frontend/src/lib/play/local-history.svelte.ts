// Browser wiring for the local-game history queue (see `local-history.ts`).

import { replayPath } from '#lib/links.ts';
import { accounts } from './accounts.svelte.ts';
import type { PrivateGame } from './review.ts';
import { DEFAULT_SERVER_URL } from './rest-client.ts';
import {
	buildSubmission,
	LocalHistoryQueue,
	type FinishedLocalGame,
	type SignedIn
} from './local-history.ts';

let saved = $state.raw<{ id: string; url: string; privateGame: PrivateGame } | null>(null);
let latestSeat = -1;
let waiting = $state(false);
/** An account is connected, or may be about to be. */
let connecting = $state(false);
let unclaimed = $state.raw<string[]>([]);
/** The latest finished local game, if it's one that gets recorded. */
let latestId: string | null = null;

export const localHistory = {
	/** The latest local game, once the server confirmed it, for the quiet
	 *  "Saved to your history" link. */
	get saved() {
		return saved;
	},
	/** Whether the latest local game is queued for an account that isn't
	 *  connected. */
	get waiting() {
		return waiting && !connecting;
	},
	/** Unclaimed games to ask the connected full account about. */
	get unclaimed() {
		return unclaimed;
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
			accountsOff: () => accounts.off,
			onSaved: (id, ref, account_id) => {
				if (id === latestId) saved = { id, url: replayPath(ref),
					privateGame: { ref, seats: [{ seat: latestSeat, account_id }] } };
			}
		});
	} catch {
		return null;
	}
	return queue;
}

function refresh() {
	waiting = latestId !== null && (queue?.isWaiting(latestId) ?? false);
	unclaimed = signedIn()?.kind === 'full' ? (queue?.unclaimed() ?? []) : [];
}

/** Answer the question about `localHistory.unclaimed`. */
export function answerUnclaimed(add: boolean) {
	const ids = unclaimed;
	if (add) void queue?.claim(ids).then(refresh);
	else queue?.discard(ids);
	refresh();
}

/** Record a finished local game. Never blocks or throws; does nothing for
 *  guests and pass-and-play. */
export function submitLocalGame(game: FinishedLocalGame) {
	saved = null;
	waiting = false;
	latestId = null;
	const q = getQueue();
	if (!q) return;
	try {
		const submission = buildSubmission(game);
		if (!submission || !q.enqueue(submission)) return;
		latestSeat = submission.human_seat;
		latestId = game.clientGameId;
		refresh();
		void q.flush().then(refresh);
	} catch (e) {
		console.warn('[history] could not queue local game:', e);
	}
}

/** Retry queued submissions on load, sign-in, `online` and when the tab
 *  becomes visible. Returns a cleanup function. */
export function installLocalHistory(): () => void {
	const q = getQueue();
	if (!q) return () => {};
	const onOnline = () => void q.flush(true).then(refresh);
	const onVisible = () => {
		if (document.visibilityState === 'visible') void q.flush().then(refresh);
	};
	window.addEventListener('online', onOnline);
	document.addEventListener('visibilitychange', onVisible);
	return () => {
		window.removeEventListener('online', onOnline);
		document.removeEventListener('visibilitychange', onVisible);
	};
}

/** Send waiting games whenever a full account connects or reconnects. */
export function watchAccount(): () => void {
	const client = accounts.client;
	const q = getQueue();
	if (!client || !q) return () => {};
	const check = () => {
		const state = client.getState();
		connecting = state.status === 'connecting' || (state.status === 'ready' && !!state.account);
		void q.observe(state)?.then(refresh);
		refresh();
	};
	check();
	const unsubscribe = client.subscribe(check);
	return () => {
		unsubscribe();
		connecting = false;
		unclaimed = [];
		void q.observe({ status: 'idle', account: null });
	};
}
