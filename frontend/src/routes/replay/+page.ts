// Legacy `/replay?ref=<local_ref>` links go to `/replay/<local_ref>`.
import { resolve } from '$app/paths';
import { redirect } from '@sveltejs/kit';
import { replayPath } from '#lib/links.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = ({ url }) => {
	const ref = url.searchParams.get('ref');
	redirect(307, ref ? replayPath(ref) : resolve('/play'));
};
