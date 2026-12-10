// Matchmaking links (`{origin}/rooms/{code}` from the accounts service) open
// the online lobby, which joins the reserved seat for the signed-in account.
import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = ({ params }) => {
	redirect(307, `/play?room=${encodeURIComponent(params.code.toUpperCase())}`);
};
