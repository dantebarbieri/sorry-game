import { resolve } from '$app/paths';

/** Where this game lives on the shared host, without a trailing slash
 *  (`paths.base` in `vite.config.ts`). */
export const BASE = resolve('/').slice(0, -1);
