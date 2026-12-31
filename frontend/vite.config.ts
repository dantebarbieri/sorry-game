import adapter from '@sveltejs/adapter-static';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

/** This game's path on games.danteb.com. */
const BASE = '/sorry';

export default defineConfig({
	plugins: [
		// Pure-SPA output: every route becomes a bundle entry, and `fallback`
		// is the HTML shell that nginx serves for any unknown path so client-side
		// routing can take over. Matches the deploy model where
		// `games.danteb.com/sorry/` is reverse-proxied, without the `/sorry`, to
		// an nginx container that also proxies `/api/*` to the Rust server.
		sveltekit({
			preprocess: vitePreprocess(),
			paths: { base: BASE },
			adapter: adapter({
				pages: 'build',
				assets: 'build',
				fallback: 'index.html',
				strict: true
			})
		})
	],
	server: {
		fs: {
			// Allow serving files from the workspace root (so the WASM pkg in
			// ../sorry-wasm or any future shared assets can be read).
			allow: ['..']
		}
	},
	worker: {
		// ES modules — the simulation worker dynamically imports the
		// generated WASM glue (`pkg/sorry_wasm.js`). IIFE (vite's default)
		// doesn't support dynamic import / code splitting.
		format: 'es'
	}
});
