// Verified history for browser-played games (game-accounts `docs/history.md`,
// "Browser-played games"). A finished local game against the computer by a
// full account is saved to localStorage *before* it is sent to
// `POST /api/history/local`, then retried with backoff until the server
// gives a final answer. With no account connected, it waits for one. Pure logic with injected dependencies so it can be
// unit-tested; `local-history.svelte.ts` wires it to the browser.

import type { PlayerAction } from '#lib/board/actions.ts';
import type { PlaySetup } from './types';
import { activeSeatSides } from './types';

export const KEY_PREFIX = 'sorry:local-history:';
/** The full account last connected in this browser. Outside `KEY_PREFIX`, so
 *  it's never read as a queued game. */
export const OWNER_KEY = 'sorry:local-history-owner';
export const MAX_QUEUED = 50;
const BASE_BACKOFF_MS = 30_000;
const MAX_BACKOFF_MS = 60 * 60_000;

export interface LocalSubmission {
	schema: 1;
	client_game_id: string;
	rules_rev: number;
	engine_build: string;
	started_at: string;
	ended_at: string;
	human_seat: number;
	record: {
		rules: string;
		seed: number;
		seats: { side: number; strategy?: string }[];
		actions: PlayerAction[];
	};
}

/** A queued submission. `body` is sent byte-for-byte on every attempt, so a
 *  resend is recognized by the server as a duplicate. */
export interface QueuedSubmission {
	id: string;
	/** Null until a player says the game is theirs. */
	account_id: string | null;
	body: string;
	queued_at: number;
	attempts: number;
	next_at: number;
}

export interface FinishedLocalGame {
	clientGameId: string;
	setup: PlaySetup;
	seed: number;
	rulesRev: number;
	engineBuild: string;
	startedAt: Date;
	endedAt: Date;
	actions: PlayerAction[];
}

/** Number of human seats in a setup. */
export function humanSeats(setup: PlaySetup): number {
	return setup.seats.filter((s) => s.type === 'Human').length;
}

/** The submission for a finished game, or null when it is not recorded
 *  (pass-and-play or no human seat). */
export function buildSubmission(game: FinishedLocalGame): LocalSubmission | null {
	if (humanSeats(game.setup) !== 1) return null;
	const sides = activeSeatSides(game.setup);
	const seats = sides.map((side) => {
		const seat = game.setup.seats[side];
		return seat.type === 'Bot' ? { side, strategy: seat.strategy } : { side };
	});
	const human_seat = seats.findIndex((s) => s.strategy === undefined);
	return {
		schema: 1,
		client_game_id: game.clientGameId,
		rules_rev: game.rulesRev,
		engine_build: game.engineBuild,
		started_at: game.startedAt.toISOString(),
		ended_at: game.endedAt.toISOString(),
		human_seat,
		record: { rules: game.setup.rules, seed: game.seed, seats, actions: game.actions }
	};
}

export interface SignedIn {
	accountId: string;
	kind: string;
	/** Game token; `force` bypasses the client's cache. */
	token(force: boolean): Promise<string | null>;
}

/** The parts of the accounts client's state that matter here. */
export interface ConnectionState {
	status: string;
	account: { id: string; kind: string } | null;
}

export interface QueueDeps {
	storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem' | 'key' | 'length'>;
	fetch: typeof fetch;
	base: string;
	now: () => number;
	/** The signed-in account, or null. */
	signedIn: () => SignedIn | null;
	/** Whether accounts are known to be off. */
	accountsOff: () => boolean;
	/** Called after `stored` / `duplicate` with the replay's ref. */
	onSaved?: (id: string, localRef: string, accountId: string) => void;
}

export function backoffMs(attempts: number): number {
	return Math.min(BASE_BACKOFF_MS * 2 ** Math.max(0, attempts - 1), MAX_BACKOFF_MS);
}

export class LocalHistoryQueue {
	#deps: QueueDeps;
	#flushing: Promise<void> | null = null;
	/** A flush asked for while another was running. */
	#next: { ignoreBackoff: boolean } | null = null;
	#connected: string | null = null;

	constructor(deps: QueueDeps) {
		this.#deps = deps;
	}

	list(): QueuedSubmission[] {
		const { storage } = this.#deps;
		const out: QueuedSubmission[] = [];
		for (let i = 0; i < storage.length; i++) {
			const key = storage.key(i);
			if (!key?.startsWith(KEY_PREFIX)) continue;
			try {
				out.push(JSON.parse(storage.getItem(key) ?? '') as QueuedSubmission);
			} catch {
				storage.removeItem(key);
				i--;
			}
		}
		return out.sort((a, b) => a.queued_at - b.queued_at);
	}

	#save(q: QueuedSubmission) {
		this.#deps.storage.setItem(KEY_PREFIX + q.id, JSON.stringify(q));
	}

	#remove(id: string) {
		this.#deps.storage.removeItem(KEY_PREFIX + id);
	}

	/** Persist a finished game for the connected full account, or with none
	 *  connected, for the one last connected here. Returns false (and stores
	 *  nothing) for guests, games that aren't recorded and accounts being off. */
	enqueue(sub: LocalSubmission | null): boolean {
		const who = this.#deps.signedIn();
		if (!sub || (who ? who.kind !== 'full' : this.#deps.accountsOff())) return false;
		const now = this.#deps.now();
		const entry: QueuedSubmission = {
			id: sub.client_game_id,
			account_id: who ? who.accountId : this.#deps.storage.getItem(OWNER_KEY),
			body: JSON.stringify(sub),
			queued_at: now,
			attempts: 0,
			next_at: now
		};
		try {
			this.#save(entry);
		} catch {
			// Storage full or unavailable: still try once from memory.
			void this.#send(entry, false);
			return true;
		}
		const all = this.list();
		for (const old of all.slice(0, Math.max(0, all.length - MAX_QUEUED))) this.#remove(old.id);
		return true;
	}

	/** Whether a game is queued for a known account. */
	isWaiting(id: string): boolean {
		return this.list().some((q) => q.id === id && q.account_id !== null);
	}

	/** Follow the accounts client. Each time a full account connects or
	 *  reconnects, all of its games are sent. */
	observe({ status, account }: ConnectionState): Promise<void> | null {
		const connected =
			status !== 'ready' ? null : account ? `${account.kind}:${account.id}` : 'signed out';
		if (connected === this.#connected) return null;
		this.#connected = connected;
		const { storage } = this.#deps;
		if (!connected) return null;
		// Signed out rather than disconnected: the next game could be anyone's.
		if (account?.kind !== 'full') {
			storage.removeItem(OWNER_KEY);
			return null;
		}
		try {
			storage.setItem(OWNER_KEY, account.id);
		} catch {
			// Storage full: games finished while disconnected stay unclaimed.
		}
		return this.flush(true);
	}

	/** Games finished with no account connected or remembered. On a shared
	 *  device they could be anyone's, so the player is asked. */
	unclaimed(): string[] {
		return this.list().flatMap((q) => (q.account_id === null ? [q.id] : []));
	}

	/** Give unclaimed games to the connected full account and send them. */
	async claim(ids: string[]): Promise<void> {
		const who = this.#deps.signedIn();
		if (who?.kind !== 'full') return;
		try {
			for (const q of this.list()) {
				if (q.account_id === null && ids.includes(q.id)) {
					this.#save({ ...q, account_id: who.accountId });
				}
			}
		} catch {
			// Storage full: the rest stay unclaimed.
		}
		await this.flush(true);
	}

	/** Remove unclaimed games the player doesn't want. */
	discard(ids: string[]) {
		for (const id of this.unclaimed()) if (ids.includes(id)) this.#remove(id);
	}

	/** Send the signed-in account's submissions whose backoff has passed
	 *  (all of them with `ignoreBackoff`, e.g. on page load or `online`).
	 *  If a flush is already running, another follows it. */
	flush(ignoreBackoff = false): Promise<void> {
		this.#next = { ignoreBackoff: ignoreBackoff || (this.#next?.ignoreBackoff ?? false) };
		this.#flushing ??= this.#run().finally(() => (this.#flushing = null));
		return this.#flushing;
	}

	async #run() {
		while (this.#next) {
			const { ignoreBackoff } = this.#next;
			this.#next = null;
			await this.#flushAll(ignoreBackoff);
		}
	}

	async #flushAll(ignoreBackoff: boolean) {
		const now = this.#deps.now();
		const who = this.#deps.signedIn();
		if (!who) return;
		for (const q of this.list()) {
			if ((!ignoreBackoff && q.next_at > now) || q.account_id !== who.accountId) continue;
			await this.#send(q, true);
		}
	}

	async #send(q: QueuedSubmission, persisted: boolean) {
		const who = this.#deps.signedIn();
		if (!who || who.accountId !== q.account_id) return;
		const attempt = async (force: boolean): Promise<Response | null> => {
			const token = await who.token(force).catch(() => null);
			if (!token) return null;
			try {
				return await this.#deps.fetch(`${this.#deps.base}/api/history/local`, {
					method: 'POST',
					headers: { 'content-type': 'application/json', authorization: `Bearer ${token}` },
					body: q.body
				});
			} catch {
				return null;
			}
		};
		let res = await attempt(false);
		if (res?.status === 401) res = await attempt(true);
		const final = res !== null && res.status !== 401 && res.status !== 429 && res.status < 500;
		if (final) {
			this.#remove(q.id);
			if (res!.ok) {
				const body = (await res!.json().catch(() => null)) as {
					status?: string;
					local_ref?: string;
				} | null;
				if ((body?.status === 'stored' || body?.status === 'duplicate') && body.local_ref) {
					this.#deps.onSaved?.(q.id, body.local_ref, who.accountId);
				}
			}
			return;
		}
		if (!persisted) return;
		const attempts = q.attempts + 1;
		this.#save({ ...q, attempts, next_at: this.#deps.now() + backoffMs(attempts) });
	}
}
