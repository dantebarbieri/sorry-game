import { describe, expect, it } from 'vitest';
import { bubblePosition } from '../bubble-position.ts';

const screen = { width: 320, height: 568 };
const bubble = { width: 272, height: 100 };

describe('bubblePosition', () => {
	it('sits below the badge', () => {
		const anchor = { left: 145, top: 100, width: 30, height: 20 };
		expect(bubblePosition(anchor, bubble, screen)).toEqual({ left: 24, top: 126 });
	});

	it('stays inside both edges of a narrow screen', () => {
		const at = (left: number) =>
			bubblePosition({ left, top: 100, width: 30, height: 20 }, bubble, screen).left;
		expect(at(0)).toBe(8);
		expect(at(290)).toBe(320 - 272 - 8);
	});

	it('goes above the badge near the bottom', () => {
		const anchor = { left: 145, top: 500, width: 30, height: 20 };
		expect(bubblePosition(anchor, bubble, screen).top).toBe(394);
	});

	it('stays on screen when neither side has room', () => {
		const anchor = { left: 145, top: 60, width: 30, height: 20 };
		const short = { width: 568, height: 140 };
		expect(bubblePosition(anchor, bubble, short).top).toBe(140 - 100 - 8);
	});
});
