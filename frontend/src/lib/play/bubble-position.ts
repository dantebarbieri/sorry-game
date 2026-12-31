export interface Box {
	left: number;
	top: number;
	width: number;
	height: number;
}

const MARGIN = 8;
const GAP = 6;

/** Where a bubble goes: below its anchor, or above when there's no room,
 *  and always inside the screen. */
export function bubblePosition(
	anchor: Box,
	bubble: { width: number; height: number },
	screen: { width: number; height: number }
): { left: number; top: number } {
	const clamp = (v: number, max: number) => Math.max(MARGIN, Math.min(v, max - MARGIN));
	const left = clamp(
		anchor.left + anchor.width / 2 - bubble.width / 2,
		screen.width - bubble.width
	);
	const below = anchor.top + anchor.height + GAP;
	const above = anchor.top - GAP - bubble.height;
	const fitsBelow = below + bubble.height <= screen.height - MARGIN;
	const top = clamp(fitsBelow || above < MARGIN ? below : above, screen.height - bubble.height);
	return { left, top };
}
