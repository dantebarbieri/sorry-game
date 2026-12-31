// Matchmaking links (`/sorry/rooms/{code}` from the accounts service) open the
// online lobby, which joins the reserved seat for the signed-in account. Any
// other room can be joined there by name.
import { resolve } from '$app/paths';
import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = ({ params }) => {
	redirect(307, resolve(`/play?room=${encodeURIComponent(params.code.toUpperCase())}`));
};
