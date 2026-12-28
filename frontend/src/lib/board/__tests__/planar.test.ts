import { describe, expect, it } from 'vitest';

import type { PlayRecord } from '../actions';
import type { BoardGeometry } from '../geometry';
import { boardRotation, planPlay, restingPoints } from '../planar';
import type { GameStateView } from '../state';

// A straight 6-space track (ids 0..5) with a Start (10 + side) per side.
function geometry(): BoardGeometry {
	const line = Array.from({ length: 6 }, (_, i) => ({
		id: i,
		kind: { Track: i },
		center: [i / 10, 0] as [number, number],
		tangent_deg: 0,
		forward: Array(4).fill(i < 5 ? i + 1 : null),
		backward: Array(4).fill(i > 0 ? i - 1 : null)
	}));
	const starts = Array.from({ length: 4 }, (_, p) => ({
		id: 10 + p,
		kind: { StartArea: p },
		center: [0, (p + 1) / 10] as [number, number],
		tangent_deg: 0,
		forward: Array(4).fill(null),
		backward: Array(4).fill(null)
	}));
	return {
		bounds: [-1, -1, 1, 1],
		spaces: [...line, ...starts],
		slides: [],
		players: starts.map((s, p) => ({ player: p, start_area: s.id, start_exit: p, home: 99 }))
	};
}

function state(pawn_positions: number[][], seat_sides?: number[]): GameStateView {
	return { num_players: 2, pawn_positions, seat_sides } as GameStateView;
}

function play(mv: PlayRecord['mv'], extra: Partial<PlayRecord> = {}): PlayRecord {
	return { type: 'Play', card: 'One', mv, bumps: [], slides: [], ...extra };
}

describe('restingPoints', () => {
	it('centers a lone pawn and separates pawns that share a space', () => {
		const [[lone, a, b]] = restingPoints(geometry(), [[3, 10, 10]]);
		expect(lone).toEqual([30, 0]);
		expect(a).not.toEqual(b);
	});
});

describe('planPlay', () => {
	it('steps through every space in either direction', () => {
		const g = geometry();
		const fwd = planPlay(g, state([[1]]), play({ type: 'Advance', pawn: 0, card_value: 3, to: 4 }), 0);
		expect(fwd[0].tracks[0].points.map(([x]) => Math.round(x))).toEqual([20, 30, 40]);
		const back = planPlay(g, state([[2]]), play({ type: 'Retreat', pawn: 0, card_value: 1, to: 1 }), 0);
		expect(back[0].tracks[0].points.map(([x]) => Math.round(x))).toEqual([10]);
	});

	it("leaves Start by the player's own side when colors are skipped", () => {
		const beats = planPlay(
			geometry(),
			state([[10], [12]], [0, 2]),
			play({ type: 'StartPawn', pawn: 0, to: 2 }),
			1
		);
		expect(beats).toHaveLength(1);
		expect(beats[0].tracks[0].points).toEqual([[20, 0]]);
	});

	it('sends a Sorry! victim home once, together with the landing pawn', () => {
		const beats = planPlay(
			geometry(),
			state([[10], [4]]),
			play(
				{ type: 'Sorry', my_pawn: 0, their_player: 1, their_pawn: 0, to: 4 },
				{ bumps: [{ player: 1, pawn: 0, from: 4, to: 11 }] }
			),
			0
		);
		expect(beats).toHaveLength(1);
		expect(beats[0].tracks).toHaveLength(2);
	});

	it('bumps pawns caught on a slide during the slide', () => {
		const beats = planPlay(
			geometry(),
			state([[0], [3]]),
			play(
				{ type: 'Advance', pawn: 0, card_value: 1, to: 1 },
				{
					bumps: [{ player: 1, pawn: 0, from: 3, to: 11 }],
					slides: [{ player: 0, pawn: 0, from: 1, to: 4, path: [2, 3, 4] }]
				}
			),
			0
		);
		expect(beats.map((b) => b.tracks.length)).toEqual([1, 2]);
	});
});

describe('boardRotation', () => {
	it('takes the short way around', () => {
		expect(boardRotation(Math.PI, 0)).toBe(-180);
		expect(boardRotation(-Math.PI / 2, 180)).toBe(270);
		expect(boardRotation(0, 270)).toBe(360);
	});
});
