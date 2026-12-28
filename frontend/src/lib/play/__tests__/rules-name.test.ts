import { describe, expect, it } from 'vitest';

import { parseRules, rulesLabel, rulesName } from '../rules-name';

describe('rules names', () => {
	it('round-trip through their parts', () => {
		for (const name of ['Standard', 'PlayOut', 'Standard+Grudges1', 'PlayOut+Grudges5']) {
			expect(rulesName(parseRules(name))).toBe(name);
		}
	});

	it('read naturally', () => {
		expect(rulesLabel('PlayOut')).toBe('Play Out');
		expect(rulesLabel('PlayOut+Grudges3')).toBe('Play Out · Holding Grudges (3)');
	});
});
