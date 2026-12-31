import { activeSeatSides, type PlaySetup, type SeatKind } from './types.ts';

/** Friendly names for bots, in the order they're given out. Mirrors
 *  `sorry-server/src/names.rs`, which names bots in online games and in the
 *  saved history of games played here. */
export const BOT_NAMES = [
	'Mia', 'Leo', 'Zoe', 'Max', 'Eva', 'Sam', 'Ivy', 'Kai',
	'Ben', 'Ana', 'Theo', 'Nia', 'Finn', 'Lily', 'Omar', 'Ruby'
];

/** Name the bots in a game on this device. Only a bot that shares the
 *  player's name gets a different one. */
export function nameBots(seats: SeatKind[], player = ''): SeatKind[] {
	const count = seats.filter((s) => s.type === 'Bot').length;
	const names = BOT_NAMES.slice(0, count);
	const same = names.findIndex((n) => n.toLowerCase() === player.trim().toLowerCase());
	if (same >= 0) names[same] = BOT_NAMES[count];
	let next = 0;
	return seats.map((s) => (s.type === 'Bot' ? { ...s, name: names[next++] } : s));
}

/** The name and strategy of a player that is a bot, or null. */
export function botAt(
	setup: PlaySetup,
	player: number
): { name: string; strategy: string } | null {
	const seat = setup.seats[activeSeatSides(setup)[player]];
	return seat?.type === 'Bot' && seat.name ? { name: seat.name, strategy: seat.strategy } : null;
}
