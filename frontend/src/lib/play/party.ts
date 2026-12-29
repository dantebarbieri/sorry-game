// Party links (`/party/{id}`): everyone who opens the same link lands in the
// same room. The page is `routes/party/[id]`.

import { ApiError } from './rest-client.ts';

const PARTY_SESSIONS_KEY = 'sorry:party-sessions';
/** Parties remembered per browser; the oldest are forgotten first. */
const MAX_PARTIES = 10;
export const MAX_NAME_LENGTH = 40;

export function isPartyId(id: string): boolean {
	return /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id);
}

export function cleanName(name: string): string {
	return [...name.trim()].slice(0, MAX_NAME_LENGTH).join('').trim();
}

/** The name in a `#name=Mom` fragment, or an empty string. */
export function nameFromHash(hash: string): string {
	return cleanName(new URLSearchParams(hash.replace(/^#/, '')).get('name') ?? '');
}

function loadPartySessions(): [id: string, token: string][] {
	if (typeof localStorage === 'undefined') return [];
	try {
		const parsed: unknown = JSON.parse(localStorage.getItem(PARTY_SESSIONS_KEY) ?? '[]');
		return Array.isArray(parsed) ? parsed : [];
	} catch {
		return [];
	}
}

/** Session token this browser got from the link before, from any tab. */
export function loadPartyToken(id: string): string | undefined {
	return loadPartySessions().find(([party]) => party === id)?.[1];
}

export function savePartyToken(id: string, token: string) {
	if (typeof localStorage === 'undefined') return;
	const others = loadPartySessions().filter(([party]) => party !== id);
	localStorage.setItem(
		PARTY_SESSIONS_KEY,
		JSON.stringify([[id, token], ...others].slice(0, MAX_PARTIES))
	);
}

export interface PartyProblem {
	message: string;
	/** The game exists but has no seat for us, so offer to watch it. */
	canWatch: boolean;
}

export function partyProblem(e: unknown): PartyProblem {
	const problem = (message: string, canWatch = false) => ({ message, canWatch });
	if (!(e instanceof ApiError)) {
		return problem("Couldn't reach the game. Check your connection and try again.");
	}
	if (e.body.includes('already started')) {
		return problem('This game has already started.', true);
	}
	if (e.body.includes('Room is full')) {
		return problem('This game is full.', true);
	}
	if (e.body.includes('Sign in to return')) {
		return problem('Your seat belongs to your account. Sign in at the top of the page to return to it.');
	}
	if (e.body.includes('maximum room capacity')) {
		return problem('Too many games are open right now. Try again in a few minutes.');
	}
	if (e.status === 503) {
		return problem('The game is being updated. Try again in a minute.');
	}
	if (e.status === 404) {
		return problem('That game has ended. Try again to start a new one.');
	}
	return problem('Something went wrong opening the game.');
}
