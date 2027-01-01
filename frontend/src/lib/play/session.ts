import type { OnlineRole } from './online-controller.svelte';
import { DEFAULT_SERVER_URL } from './rest-client.ts';
import type { PlaySetup } from './types';

const SETUP_KEY = 'sorry:last-setup';
const SESSION_KEY = 'sorry:online-session';
const PLAYER_NAME_KEY = 'sorry:player-name';

/** This tab's place in an online room. */
export type Session = {
	baseUrl: string;
	code: string;
	token: string;
	role: OnlineRole;
	/** Seat index for players, spectator index for spectators. */
	index: number;
	/** The seat was taken signed in, so only that account can return to it. */
	account?: boolean;
	/** Set when a party link led here, to get back in if the seat is lost. */
	party?: {
		id: string;
		name: string;
		/** Already rejoined once without reaching the room since. */
		retried?: boolean;
	};
};

export function loadSetup(): PlaySetup | null {
	if (typeof sessionStorage === 'undefined') return null;
	const raw = sessionStorage.getItem(SETUP_KEY);
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<PlaySetup> & {
			numPlayers?: number;
		};
		if (!parsed || !Array.isArray(parsed.seats) || !parsed.rules) return null;
		// Pad to 4 seats so older stored setups (fewer-seat variants) still
		// load cleanly. A numeric `numPlayers` from the previous schema is
		// interpreted by marking the excess seats as Empty.
		const seats: PlaySetup['seats'] = Array.from({ length: 4 }, (_, i) => {
			if (typeof parsed.numPlayers === 'number' && i >= parsed.numPlayers) {
				return { type: 'Empty' } as const;
			}
			return (
				parsed.seats?.[i] ?? ({ type: 'Bot', strategy: 'Random' } as const)
			);
		});
		return { rules: parsed.rules, seats };
	} catch {
		return null;
	}
}

export function saveSetup(setup: PlaySetup) {
	if (typeof sessionStorage === 'undefined') return;
	sessionStorage.setItem(SETUP_KEY, JSON.stringify(setup));
}

export function loadSession(): Session | null {
	if (typeof sessionStorage === 'undefined') return null;
	const raw = sessionStorage.getItem(SESSION_KEY);
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<Session> & { playerIndex?: number };
		// Back-compat: previous versions stored { playerIndex } without role.
		if (!parsed.role) {
			return {
				baseUrl: parsed.baseUrl ?? DEFAULT_SERVER_URL,
				code: parsed.code ?? '',
				token: parsed.token ?? '',
				role: 'player',
				index: parsed.playerIndex ?? parsed.index ?? 0
			};
		}
		return parsed as Session;
	} catch {
		return null;
	}
}

export function saveSession(session: Session) {
	if (typeof sessionStorage === 'undefined') return;
	sessionStorage.setItem(SESSION_KEY, JSON.stringify(session));
}

export function clearSession() {
	if (typeof sessionStorage === 'undefined') return;
	sessionStorage.removeItem(SESSION_KEY);
}

/** The name this browser last played online with. */
export function loadPlayerName(): string {
	if (typeof localStorage === 'undefined') return '';
	return localStorage.getItem(PLAYER_NAME_KEY) ?? '';
}

export function savePlayerName(name: string) {
	if (typeof localStorage === 'undefined') return;
	localStorage.setItem(PLAYER_NAME_KEY, name.trim());
}

/** The session after the server says which seat it holds. */
export function seatedSession(session: Session, index: number): Session {
	return { ...session, role: 'player', index };
}

/** Record the server-confirmed seat, so a reload returns to it. */
export function saveSeat(token: string, index: number) {
	const stored = loadSession();
	if (stored && stored.token === token) saveSession(seatedSession(stored, index));
}
