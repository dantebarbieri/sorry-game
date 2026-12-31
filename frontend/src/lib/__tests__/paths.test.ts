import { readFileSync, readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { ALL_GAMES_URL, replayPath } from '../links.ts';
import { BASE } from '../paths.ts';

const SRC = fileURLToPath(new URL('../../', import.meta.url));

const sources = readdirSync(SRC, { recursive: true, withFileTypes: true })
	.filter((entry) => entry.isFile() && /\.(?:ts|svelte|html)$/.test(entry.name))
	.map((entry) => relative(SRC, join(entry.parentPath, entry.name)))
	.filter((file) => !file.includes('__tests__') && !file.startsWith(join('lib', 'pkg')))
	.map((file) => ({ file, text: withoutComments(readFileSync(join(SRC, file), 'utf8')) }));

function withoutComments(text: string): string {
	return text.replace(/\/\*[\s\S]*?\*\/|<!--[\s\S]*?-->/g, '').replace(/(^|\s)\/\/.*$/gm, '$1');
}

/** Paths that start at the root of the host, where other games live: a quoted
 *  `/…`, an origin or host followed by `/…`, or a CSS `url(/…)`. */
function rootAbsolute(text: string): string[] {
	const found: string[] = [];
	const paths = /(["'`])\/(?![/*])[^"'`\n]*|\b(?:origin|host)\}\/[^"'`\s]*|url\(\/(?!\/)[^)]*\)/g;
	for (const match of text.matchAll(paths)) {
		const before = text.slice(0, match.index);
		// These add the base path or another address themselves, or are route ids.
		if (/\b(?:resolve|api|join)\(\s*$|\broute: $|\broute\.id === $|\brpc<[^()]*>\(\s*'[A-Z]+',\s*$/.test(before)) continue;
		found.push(match[0].replace(/^["'`]/, ''));
	}
	return found;
}

describe('base path', () => {
	it('is where the shared host serves this game', () => {
		expect(BASE).toBe('/sorry');
		expect(ALL_GAMES_URL).toBe('/');
		expect(replayPath('a/b')).toBe('/sorry/replay/a%2Fb');
	});

	it('finds root-absolute paths however they are written', () => {
		for (const bad of [
			'<a href="/play">',
			"goto('/play')",
			'goto(`/play?room=${code}`)',
			"fetch('/api/meta')",
			"const URL = '/models/piece.glb';",
			'`${location.origin}/party/${id}`',
			"page.url.pathname === '/play'",
			'background: url(/favicon.svg);'
		]) {
			expect(rootAbsolute(bad), bad).toHaveLength(1);
		}
	});

	it('is in every link, request and address the app builds', () => {
		expect(sources.length).toBeGreaterThan(50);
		const found = sources.flatMap(({ file, text }) => rootAbsolute(text).map((p) => `${file}: ${p}`));
		expect(found.filter((f) => !f.startsWith(join('lib', 'links.ts')))).toEqual([]);
	});
});

describe('browser storage', () => {
	it('uses only names that start with the game, because every game shares it', () => {
		const names = sources.flatMap(({ text }) =>
			[
				...text.matchAll(/\b(?:[A-Z_]+_)?(?:KEY|PREFIX) = ["'`]([^"'`]*)/g),
				...text.matchAll(
					/\b(?:getItem|setItem|removeItem|caches\.open|locks\.request|BroadcastChannel|indexedDB\.open)\(\s*["'`]([^"'`]*)/g
				)
			].map((match) => match[1])
		);
		expect(names.length).toBeGreaterThan(7);
		for (const name of names) expect(name).toMatch(/^sorry:/);
	});

	it('never clears what the other games keep', () => {
		for (const { file, text } of sources) expect(text, file).not.toMatch(/Storage\.clear\(/);
	});
});
