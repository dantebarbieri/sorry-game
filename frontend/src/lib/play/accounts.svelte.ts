// Optional shared-accounts integration. Everything here is inert unless the
// server's `/api/meta` advertises `accounts` (i.e. `ACCOUNTS_INTERNAL_URL` is
// set server-side); without it online play is anonymous exactly as before.
// Accounts are served at `/accounts` on this page's own origin, so only this
// site's game server is ever given a token.

import { AccountsClient } from '@danteb/accounts-client';
import { DEFAULT_SERVER_URL, meta, type AccountsMeta } from './rest-client';

const ANSWER_TIMEOUT_MS = 5000;

let client = $state.raw<AccountsClient | null>(null);
let info = $state.raw<AccountsMeta | null>(null);
let off = false;

export const accounts = {
	/** The browser accounts client, or null when accounts are disabled. */
	get client() {
		return client;
	},
	/** Server-advertised accounts config, or null when disabled. */
	get info() {
		return info;
	},
	/** Whether accounts are known to be disabled. False while the server
	 *  hasn't answered. */
	get off() {
		return off;
	}
};

/** Enable (or disable) accounts from a `/api/meta` response. */
export function configureAccounts(meta: AccountsMeta | undefined | null) {
	if (typeof window === 'undefined') return;
	if (!meta) {
		client?.destroy();
		client = null;
		info = null;
		return;
	}
	info = meta;
	if (client) return;
	client = new AccountsClient({ game: 'sorry' });
	void client.start();
}

/** Whether `base` is this site's own game server. */
export function isOwnServer(base: string): boolean {
	return base.trim().replace(/\/+$/, '') === DEFAULT_SERVER_URL;
}

/** Enable accounts if the game server at `base` advertises them in
 *  `/api/meta`; an unreachable server, or one that isn't this site's,
 *  disables them. */
export async function probeAccounts(base: string) {
	if (!isOwnServer(base)) return configureAccounts(null);
	try {
		const advertised = (await meta(base)).accounts;
		off = !advertised;
		configureAccounts(advertised);
	} catch {
		configureAccounts(null);
	}
}

/** Nobody is signed in: accounts answered, and there is no account. Any other
 *  failure to get a token is an outage. */
export function isSignedOut(e: unknown): boolean {
	return (e as { code?: unknown } | null)?.code === 'signed_out';
}

/** Token for the game server at `base` when signed in (guest or full), else
 *  null. Never throws: an accounts outage falls back to anonymous play. */
export async function gameToken(base: string): Promise<string | null> {
	const c = client;
	if (!c || !isOwnServer(base) || !c.getState().account) return null;
	try {
		return await c.getToken('game');
	} catch (e) {
		console.warn('[accounts] token unavailable:', e);
		return null;
	}
}

/** Token to take a seat at `base` with, or null to take it by name. Throws if
 *  someone is signed in but can't be confirmed, so they never get an anonymous
 *  seat by accident. */
export async function seatToken(base: string): Promise<string | null> {
	if (!isOwnServer(base)) return null;
	await accountsAnswered();
	if (!client?.getState().account) return null;
	try {
		return await client.getToken('game');
	} catch (e) {
		throw new Error(
			isSignedOut(e)
				? "You're signed out. Sign in again, or try once more to play by name."
				: "Your account couldn't be confirmed. Try again in a moment."
		);
	}
}

/** Token to return to an account's seat with. Rejects when there is none; see
 *  {@link isSignedOut}. */
export async function returnToken(base: string): Promise<string> {
	if (!client) await probeAccounts(base);
	if (!client || !isOwnServer(base)) throw new Error('Accounts are unavailable');
	return client.getToken('game');
}

/** Calls `fn` whenever someone signs in from now on. Returns a cleanup
 *  function. */
export function onSignIn(fn: () => void): (() => void) | undefined {
	const c = client;
	if (!c) return undefined;
	let last = c.getState().account?.id;
	return c.subscribe(() => {
		const id = c.getState().account?.id;
		const signedIn = id !== undefined && id !== last;
		last = id;
		if (signedIn) fn();
	});
}

/** Resolves once accounts knows whether someone is signed in, or after a few
 *  seconds without an answer. */
export async function accountsAnswered(): Promise<void> {
	if (!client) return;
	await Promise.race([
		settled(client),
		new Promise<void>((resolve) => setTimeout(resolve, ANSWER_TIMEOUT_MS))
	]);
}

/** The signed-in player's name and game token, for joining without a click.
 *  Null when signed out, or if accounts hasn't answered within `timeoutMs`. */
export async function signedInPlayer(
	base: string,
	timeoutMs: number
): Promise<{ name: string; bearer: string | null } | null> {
	const deadline = new Promise<null>((resolve) => setTimeout(() => resolve(null), timeoutMs));
	await Promise.race([probeAccounts(base).then(() => client && settled(client)), deadline]);
	const account = client?.getState().account;
	if (!account) return null;
	return { name: account.name, bearer: await Promise.race([gameToken(base), deadline]) };
}

/** Resolves once the client knows whether someone is signed in. */
function settled(c: AccountsClient): Promise<void> {
	return new Promise((resolve) => {
		const check = () => {
			const { status } = c.getState();
			if (status !== 'ready' && status !== 'unavailable') return;
			unsubscribe();
			resolve();
		};
		const unsubscribe = c.subscribe(check);
		check();
	});
}
