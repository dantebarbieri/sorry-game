#!/usr/bin/env node
// Vendor the shared accounts TS client (`@danteb/accounts-client`, which
// also provides the `<accounts-header>` widget) from
// dantebarbieri/game-accounts at a pinned commit. It isn't published to npm,
// so we build + `pnpm pack` it and commit the tarball under `frontend/vendor/`;
// package.json references it with `file:`. CI and Docker builds then need
// nothing beyond `pnpm install --frozen-lockfile`.
//
// To bump: change REV, run `node scripts/vendor-accounts.mjs` from
// `frontend/`, then `pnpm install` and commit vendor/ + pnpm-lock.yaml.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO = 'https://github.com/dantebarbieri/game-accounts';
export const REV = '046033f3fc8c4b7a8640135770fc732cda00c2ff';
const PACKAGES = ['client'];

const frontend = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const vendor = join(frontend, 'vendor');
const shell = process.platform === 'win32';
const run = (cmd, args, cwd) => execFileSync(cmd, args, { cwd, stdio: 'inherit', shell });

const work = mkdtempSync(join(tmpdir(), 'game-accounts-'));
try {
	run('git', ['init', '-q'], work);
	run('git', ['fetch', '-q', '--depth', '1', REPO, REV], work);
	run('git', ['checkout', '-q', 'FETCH_HEAD'], work);
	run('pnpm', ['install', '--frozen-lockfile'], work);
	run('pnpm', ['--filter', '@danteb/accounts-client', 'build'], work);

	mkdirSync(vendor, { recursive: true });
	for (const f of readdirSync(vendor)) if (f.endsWith('.tgz')) rmSync(join(vendor, f));
	for (const pkg of PACKAGES) {
		run('pnpm', ['pack', '--pack-destination', vendor], join(work, 'packages', pkg));
	}
	console.log(`Vendored ${REPO}@${REV} into ${vendor}:`);
	for (const f of readdirSync(vendor)) console.log(`  ${f}`);
} finally {
	rmSync(work, { recursive: true, force: true });
}
