// Pure layout and motion planning for the 2D board. Coordinates are board
// units scaled by 100, matching the SVG viewBox in `Board2D.svelte`.

import type { PlayRecord } from './actions';
import type { BoardGeometry, SpaceId } from './geometry';
import { hopPath } from './paths';
import type { GameStateView } from './state';

export const SCALE = 100;
const STACK_RADIUS = 6.4;

const HOP_MS = 120;
const SLIDE_MS = 55;
const ARC_MS = 380;
const PASS_DWELL_MS = 500;

export type Point = [number, number];

/** One pawn moving through `points`, spending `ms` on each. */
export interface Track {
	player: number;
	pawn: number;
	points: Point[];
	ms: number;
}

/** Tracks that run together; `dwell` holds the beat with nothing moving. */
export interface Beat {
	tracks: Track[];
	dwell?: number;
}

export function spacePoint(geometry: BoardGeometry, id: SpaceId): Point {
	const layout = geometry.spaces.find((s) => s.id === id);
	return layout ? [layout.center[0] * SCALE, layout.center[1] * SCALE] : [0, 0];
}

/** Resting place of every pawn; pawns sharing a space fan out in a ring. */
export function restingPoints(geometry: BoardGeometry, positions: SpaceId[][]): Point[][] {
	const sharers = new Map<SpaceId, string[]>();
	positions.forEach((row, p) =>
		row.forEach((id, k) => sharers.set(id, [...(sharers.get(id) ?? []), `${p}:${k}`]))
	);
	return positions.map((row, p) =>
		row.map((id, k) => {
			const [x, y] = spacePoint(geometry, id);
			const here = sharers.get(id) ?? [];
			if (here.length < 2) return [x, y];
			const angle = (here.indexOf(`${p}:${k}`) / here.length) * Math.PI * 2 + Math.PI / 4;
			return [x + Math.cos(angle) * STACK_RADIUS, y + Math.sin(angle) * STACK_RADIUS];
		})
	);
}

/** Break a play into beats that run one after another. */
export function planPlay(
	geometry: BoardGeometry,
	prev: GameStateView,
	record: PlayRecord,
	player: number
): Beat[] {
	const side = prev.seat_sides?.[player] ?? player;
	const at = (id: SpaceId) => spacePoint(geometry, id);
	const from = (p: number, pawn: number) => prev.pawn_positions[p]?.[pawn];
	const beats: Beat[] = [];

	const walk = (pawn: number, start: SpaceId | undefined, to: SpaceId, back = false) => {
		if (start === undefined) return;
		const path = hopPath(geometry, side, start, to, back ? 'backward' : 'forward');
		const points = path ? path.slice(1).map(at) : [at(to)];
		beats.push({ tracks: [{ player, pawn, points, ms: HOP_MS }] });
	};
	const arc = (p: number, pawn: number, to: SpaceId): Track => ({
		player: p,
		pawn,
		points: [at(to)],
		ms: ARC_MS
	});

	const mv = record.mv;
	const bumps = record.bumps.slice();
	switch (mv.type) {
		case 'Advance':
		case 'Retreat':
			walk(mv.pawn, from(player, mv.pawn), mv.to, mv.type === 'Retreat');
			break;
		case 'StartPawn': {
			const exit = geometry.players[side]?.start_exit ?? mv.to;
			beats.push({ tracks: [{ player, pawn: mv.pawn, points: [at(exit)], ms: HOP_MS * 2 }] });
			if (exit !== mv.to) walk(mv.pawn, exit, mv.to);
			break;
		}
		case 'Sorry': {
			const tracks = [arc(player, mv.my_pawn, mv.to)];
			const i = bumps.findIndex((b) => b.player === mv.their_player && b.pawn === mv.their_pawn);
			if (i >= 0) {
				const [b] = bumps.splice(i, 1);
				tracks.push(arc(b.player, b.pawn, b.to));
			}
			beats.push({ tracks });
			break;
		}
		case 'SwapEleven': {
			const mine = from(player, mv.my_pawn);
			const theirs = from(mv.their_player, mv.their_pawn);
			if (mine !== undefined && theirs !== undefined) {
				beats.push({
					tracks: [arc(player, mv.my_pawn, theirs), arc(mv.their_player, mv.their_pawn, mine)]
				});
			}
			break;
		}
		case 'SplitSeven':
			walk(mv.first.pawn, from(player, mv.first.pawn), mv.first.to);
			walk(mv.second.pawn, from(player, mv.second.pawn), mv.second.to);
			break;
		case 'Pass':
			beats.push({ tracks: [], dwell: PASS_DWELL_MS });
			break;
	}

	for (const slide of record.slides) {
		const tracks: Track[] = [
			{ player: slide.player, pawn: slide.pawn, points: slide.path.map(at), ms: SLIDE_MS }
		];
		for (let i = bumps.length - 1; i >= 0; i--) {
			if (!slide.path.includes(bumps[i].from)) continue;
			const [b] = bumps.splice(i, 1);
			tracks.push(arc(b.player, b.pawn, b.to));
		}
		beats.push({ tracks });
	}
	if (bumps.length > 0) beats.push({ tracks: bumps.map((b) => arc(b.player, b.pawn, b.to)) });
	return beats;
}

/** Quarter-turn (degrees) nearest `current` that faces `azimuth` downward. */
export function boardRotation(azimuth: number, current: number): number {
	const target = Math.round(azimuth / (Math.PI / 2)) * 90;
	const delta = ((((target - current) % 360) + 540) % 360) - 180;
	return current + delta;
}
