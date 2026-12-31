#!/usr/bin/env node
// Vendor the shared accounts TS client (`@danteb/accounts-client`, which
// also provides the `<accounts-header>` widget) from
// dantebarbieri/game-accounts at a pinned commit. It isn't published to npm,
// so we build + `pnpm pack` it and commit the tarball under `frontend/vendor/`;
// package.json references it with `file:`. CI and Docker builds then need
// nothing beyond `pnpm install --frozen-lockfile`.
//
// To bump: change REV, run `node scripts/vendor-accounts.mjs` from
// `frontend/`, then `pnpm install` and `cargo check`, and commit. REV is the
// only pin to edit: this also writes it to sorry-server/Cargo.toml, and the
// tarball's name to package.json.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO = 'https://github.com/dantebarbieri/game-accounts';
export const REV = 'd97f3ce071161dc62f10f80a50935b3b5b994c54';
const PACKAGES = ['client'];

const frontend = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const vendor = join(frontend, 'vendor');
const shell = process.platform === 'win32';
const rewrite = (file, pattern, value) =>
	writeFileSync(file, readFileSync(file, 'utf8').replace(pattern, value));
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
	for (const f of readdirSync(vendor)) {
		const name = f.replace(/\d.*$/, '');
		rewrite(join(frontend, 'package.json'), new RegExp(`${name}\\d[^"]*`, 'g'), f);
	}
	const cargo = join(frontend, '../sorry-server/Cargo.toml');
	rewrite(cargo, /(game-accounts", rev = ")[0-9a-f]+/g, `$1${REV}`);
	console.log(`Vendored ${REPO}@${REV} into ${vendor}:`);
	for (const f of readdirSync(vendor)) console.log(`  ${f}`);
} finally {
	rmSync(work, { recursive: true, force: true });
}
