import { describe, expect, it } from 'vitest';
import { botAt, nameBots } from '../bot-names.ts';
import type { SeatKind } from '../types.ts';

const greedy: SeatKind = { type: 'Bot', strategy: 'Greedy' };
const names = (seats: SeatKind[]) => seats.map((s) => (s.type === 'Bot' ? s.name : null));

describe('nameBots', () => {
	it('gives bots with the same strategy different names', () => {
		const seats = nameBots([{ type: 'Human' }, greedy, { type: 'Empty' }, greedy]);
		expect(names(seats)).toEqual([null, 'Mia', null, 'Leo']);
		expect(seats[1]).toMatchObject({ strategy: 'Greedy' });
	});

	it('avoids the name of the person playing, whatever its case', () => {
		const seats = nameBots([{ type: 'Human' }, greedy, greedy, greedy], ' leo ');
		expect(names(seats)).toEqual([null, 'Mia', 'Max', 'Zoe']);
	});

	it('gives the same names again for the same seats', () => {
		const seats = nameBots([greedy, greedy, greedy, greedy]);
		expect(nameBots(seats)).toEqual(seats);
	});
});

describe('botAt', () => {
	it('skips colors that are not playing', () => {
		const seats = nameBots([{ type: 'Human' }, { type: 'Empty' }, greedy, greedy]);
		const setup = { rules: 'Standard', seats };
		expect(botAt(setup, 0)).toBeNull();
		expect(botAt(setup, 1)).toEqual({ name: 'Mia', strategy: 'Greedy', takenOver: false });
		expect(botAt(setup, 2)?.name).toBe('Leo');
	});

	it('is null for a setup saved before bots had names', () => {
		expect(botAt({ rules: 'Standard', seats: [greedy, greedy] }, 0)).toBeNull();
	});
});
