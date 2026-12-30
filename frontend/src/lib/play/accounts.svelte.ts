// Optional shared-accounts integration. Everything here is inert unless the
// server's `/api/meta` advertises `accounts` (i.e. `ACCOUNTS_INTERNAL_URL` is
// set server-side); without it online play is anonymous exactly as before.

import { AccountsClient } from '@danteb/accounts-client';
import { meta, type AccountsMeta } from './rest-client';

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
	if (client && info?.public_url === meta.public_url) {
		info = meta;
		return;
	}
	client?.destroy();
	try {
		client = new AccountsClient({ origin: meta.public_url });
		info = meta;
		void client.start();
	} catch (e) {
		console.warn('[accounts] disabled:', e);
		client = null;
		info = null;
	}
}

/** Enable accounts if the game server at `base` advertises them in
 *  `/api/meta`; an unreachable server disables them. */
export async function probeAccounts(base: string) {
	try {
		const advertised = (await meta(base)).accounts;
		off = !advertised;
		configureAccounts(advertised);
	} catch {
		configureAccounts(null);
	}
}

/** Game-scoped bearer token when signed in (guest or full), else null.
 *  Never throws: an accounts outage falls back to anonymous play. */
export async function gameToken(): Promise<string | null> {
	const c = client;
	if (!c || !c.getState().account) return null;
	try {
		return await c.getToken('game');
	} catch (e) {
		console.warn('[accounts] token unavailable:', e);
		return null;
	}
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
	return { name: account.name, bearer: await Promise.race([gameToken(), deadline]) };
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
