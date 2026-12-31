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

export interface BotPlayer {
	name: string;
	strategy: string;
	/** Finishing for a person who left; `name` is theirs. */
	takenOver: boolean;
}

/** The bot playing for `player`, or null. */
export function botAt(setup: PlaySetup, player: number): BotPlayer | null {
	const seat = setup.seats[activeSeatSides(setup)[player]];
	if (seat?.type !== 'Bot' || !seat.name) return null;
	return { name: seat.name, strategy: seat.strategy, takenOver: seat.takenOver ?? false };
}
