import { describe, expect, it } from 'vitest';
import { HoverIntent } from '../hover-intent.ts';

const move = (movementX: number, movementY: number, pointerType = 'mouse') => ({
	pointerType,
	movementX,
	movementY
});

describe('HoverIntent', () => {
	it('opens only for a mouse that moves', () => {
		const hover = new HoverIntent();
		hover.entered();
		expect(hover.opens(move(0, 0))).toBe(false);
		expect(hover.opens(move(1, 0, 'touch'))).toBe(false);
		expect(hover.opens(move(1, 0))).toBe(true);
		expect(hover.opens(move(0, -1))).toBe(true);
	});

	it('stays closed until the mouse has left and come back', () => {
		const hover = new HoverIntent();
		hover.entered();
		hover.closed();
		expect(hover.opens(move(1, 1))).toBe(false);
		hover.entered();
		expect(hover.opens(move(1, 1))).toBe(true);
	});
});
