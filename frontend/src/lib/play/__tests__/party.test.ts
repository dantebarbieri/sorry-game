import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	isPartyId,
	loadPartyToken,
	MAX_NAME_LENGTH,
	nameFromHash,
	partyProblem,
	savePartyToken
} from '../party.ts';
import { ApiError, joinParty } from '../rest-client.ts';

const PARTY = '3f1c9a52-7d0e-4b7a-9c55-0a1b2c3d4e5f';

describe('isPartyId', () => {
	it('accepts only UUIDs', () => {
		expect(isPartyId(PARTY)).toBe(true);
		expect(isPartyId('ABC234')).toBe(false);
		expect(isPartyId(`${PARTY}/../rooms`)).toBe(false);
	});
});

describe('nameFromHash', () => {
	it('decodes and trims the name', () => {
		expect(nameFromHash('#name=Mom')).toBe('Mom');
		expect(nameFromHash(`#name=${encodeURIComponent('  Zoë + Al ')}`)).toBe('Zoë + Al');
	});

	it('limits the length without splitting characters', () => {
		const name = nameFromHash(`#name=${encodeURIComponent('🎲'.repeat(100))}`);
		expect(name).toBe('🎲'.repeat(MAX_NAME_LENGTH));
	});

	it('is empty when missing, and survives bad encoding', () => {
		expect(nameFromHash('')).toBe('');
		expect(nameFromHash('#other=1')).toBe('');
		expect(() => nameFromHash('#name=%E0%A4%A')).not.toThrow();
	});
});

describe('party sessions', () => {
	beforeEach(() => {
		const items = new Map<string, string>();
		vi.stubGlobal('localStorage', {
			getItem: (key: string) => items.get(key) ?? null,
			setItem: (key: string, value: string) => items.set(key, value)
		});
	});
	afterEach(() => vi.unstubAllGlobals());

	it('remembers the latest session for each party', () => {
		expect(loadPartyToken(PARTY)).toBeUndefined();
		savePartyToken(PARTY, 'old');
		savePartyToken('other', 'x');
		savePartyToken(PARTY, 'new');
		expect(loadPartyToken(PARTY)).toBe('new');
		expect(loadPartyToken('other')).toBe('x');
	});

	it('forgets the oldest parties', () => {
		savePartyToken(PARTY, 'first');
		for (let i = 0; i < 10; i++) savePartyToken(`party-${i}`, 'x');
		expect(loadPartyToken(PARTY)).toBeUndefined();
		expect(loadPartyToken('party-9')).toBe('x');
	});

	it('ignores corrupt storage', () => {
		localStorage.setItem('sorry:party-sessions', '{');
		expect(loadPartyToken(PARTY)).toBeUndefined();
	});
});

describe('joinParty', () => {
	afterEach(() => vi.unstubAllGlobals());

	it('posts the name, held session and game token', async () => {
		const fetch = vi.fn(async () => Response.json({ room_code: 'ABC234', created: true }));
		vi.stubGlobal('fetch', fetch);
		const req = { player_name: 'Mom', session_token: 'held' };
		const res = await joinParty(PARTY, req, 'http://x', 'game-token');
		expect(res.room_code).toBe('ABC234');
		expect(fetch).toHaveBeenCalledWith(`http://x/api/party/${PARTY}`, {
			method: 'POST',
			headers: { 'content-type': 'application/json', authorization: 'Bearer game-token' },
			body: JSON.stringify(req)
		});
	});

	it('keeps the server error for the page to explain', async () => {
		vi.stubGlobal('fetch', async () => new Response('Game already started', { status: 400 }));
		const error = await joinParty(PARTY, { player_name: 'Mom' }, 'http://x').catch((e) => e);
		expect(partyProblem(error)).toEqual({
			message: 'This game has already started.',
			canWatch: true
		});
	});
});

describe('partyProblem', () => {
	const from = (status: number, body: string) => partyProblem(new ApiError('raw', status, body));

	it('offers to watch only when there is a game without a free seat', () => {
		expect(from(400, 'Room is full (all slots are taken by human players)').canWatch).toBe(true);
		expect(from(400, 'Server is at maximum room capacity').canWatch).toBe(false);
		expect(from(503, 'updating').canWatch).toBe(false);
		expect(partyProblem(new Error('offline')).canWatch).toBe(false);
	});

	it('never shows raw server text', () => {
		expect(from(500, 'stack trace').message).toBe('Something went wrong opening the game.');
	});
});
