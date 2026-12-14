// Legacy `/replay?ref=<local_ref>` links go to `/replay/<local_ref>`.
import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = ({ url }) => {
	const ref = url.searchParams.get('ref');
	redirect(307, ref ? `/replay/${encodeURIComponent(ref)}` : '/play');
};
