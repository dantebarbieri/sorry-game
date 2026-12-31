import { resolve } from '$app/paths';

/** The games portal, listing every game, at the root of the shared host. */
export const ALL_GAMES_URL = '/';

/** A finished game's replay page. */
export function replayPath(ref: string): string {
	return resolve('/replay/[id]', { id: encodeURIComponent(ref) });
}
