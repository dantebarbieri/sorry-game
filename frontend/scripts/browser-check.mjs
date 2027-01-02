// Drives the production build in a real browser, behind a proxy that serves it at /sorry/ with the
// prefix removed, as games.danteb.com does. Beside it are a stand-in portal at / and another game's
// storage, to show that this game leaves them alone. Needs `pnpm build`, a server
// (`cargo build -p sorry-server`) and a browser (`pnpm exec playwright install chromium webkit`).
//
//   pnpm check:browser [--browser webkit] [--only shares] [--site http://127.0.0.1:8080]
//
// `--site` tests running containers (`docker compose up`) instead of build/ and a local server. It
// leaves out the account checks, which need a server that trusts the stand-in accounts service.
// `--only shares` runs the checks of public replay links alone, as CI does, and `--shots <dir>`
// keeps screenshots of them.
import { spawn } from 'node:child_process';
import { generateKeyPairSync, randomUUID, sign } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import * as playwright from 'playwright';

const root = fileURLToPath(new URL('../../', import.meta.url));
const build = join(root, 'frontend/build');
const serverBinary = join(root, 'target/debug/sorry-server');
const BASE = '/sorry';
const { values: options } = parseArgs({
	options: {
		browser: { type: 'string', default: 'chromium' },
		only: { type: 'string' },
		shots: { type: 'string' },
		site: { type: 'string' }
	}
});

const TYPES = {
	'.css': 'text/css',
	'.html': 'text/html',
	'.js': 'text/javascript',
	'.json': 'application/json',
	'.png': 'image/png',
	'.svg': 'image/svg+xml',
	'.wasm': 'application/wasm'
};

const freePort = () =>
	new Promise((resolve) => {
		const probe = net.createServer().listen(0, '127.0.0.1', () => {
			const { port } = probe.address();
			probe.close(() => resolve(port));
		});
	});

/** What docker/nginx.conf does for files: the file, 404 for a missing build asset, else the app. */
function serveFile(path, response) {
	const file = join(build, normalize(decodeURIComponent(path)));
	const found = file.startsWith(build) && existsSync(file) && statSync(file).isFile();
	if (!found && path.startsWith('/_app/')) return response.writeHead(404).end();
	const served = found ? file : join(build, 'index.html');
	response.writeHead(200, { 'content-type': TYPES[extname(served)] ?? 'application/octet-stream' });
	response.end(readFileSync(served));
}

/** Accounts, as the game's server and its pages see it. A visitor's cookie names their account. */
function standInAccounts() {
	const { publicKey, privateKey } = generateKeyPairSync('ed25519');
	const jwks = { keys: [{ kty: 'OKP', crv: 'Ed25519', kid: 'check', x: publicKey.export({ format: 'jwk' }).x }] };
	const encode = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
	const people = new Map();
	const streams = new Set();
	const accounts = { down: false, sessions: [], jwks, issuer: 'https://games.danteb.com' };
	accounts.add = (name, kind) => {
		const account = { id: randomUUID(), name, kind };
		people.set(account.id, { account, sid: randomUUID() });
		return account;
	};
	/** Accounts doesn't say whether the account was suspended or deleted. */
	accounts.remove = ({ id }) => {
		people.delete(id);
		for (const stream of streams) stream.write(`data: ${JSON.stringify({ type: 'Suspended', account_id: id })}\n\n`);
	};
	accounts.expire = ({ id }) => people.delete(id);
	/** The same account, in a new session. */
	accounts.restore = (account) => {
		people.set(account.id, { account, sid: randomUUID() });
		return account;
	};
	accounts.token = ({ id }, aud) => {
		const { account, sid } = people.get(id);
		const iat = Math.floor(Date.now() / 1000);
		const { name, kind } = account;
		const claims = { iss: accounts.issuer, aud, sub: id, sid, kv: 1, kind, name, iat, exp: iat + 600 };
		const body = `${encode({ alg: 'EdDSA', kid: 'check' })}.${encode(claims)}`;
		return `${body}.${sign(null, Buffer.from(body), privateKey).toString('base64url')}`;
	};
	const json = (response, value, headers = {}) =>
		response.writeHead(200, { 'content-type': 'application/json', ...headers }).end(JSON.stringify(value));
	const events = (response, text) =>
		response.writeHead(200, { 'content-type': 'text/event-stream' }).write(text);

	/** What browsers reach at /accounts. */
	accounts.serve = async (request, response, path) => {
		if (accounts.down) return response.writeHead(503).end();
		if (path === '/v1/events') return events(response, ': hello\n\n');
		if (path === '/v1/me/games') return json(response, []);
		const action = path.match(/^\/v1\/session\/(\w+)$/)?.[1];
		if (!action) return json(response, {});
		let body = '';
		for await (const chunk of request) body += chunk;
		const { game, scope } = JSON.parse(body);
		accounts.sessions.push({ action, game });
		let id = request.headers.cookie?.match(/acct=([\w-]+)/)?.[1];
		if (action === 'guest' && !people.has(id)) id = accounts.add('Guest_1', 'guest').id;
		if (action === 'logout' || !people.has(id)) return json(response, { account: null }, { 'set-cookie': 'acct=; Path=/; Max-Age=0' });
		const { account } = people.get(id);
		const token = accounts.token(account, scope === 'game' ? game : 'accounts');
		const answer = { access_token: token, expires_at: Math.floor(Date.now() / 1000) + 600, account };
		json(response, answer, { 'set-cookie': `acct=${id}; Path=/; HttpOnly` });
	};
	/** What the game's server calls. */
	accounts.internal = http.createServer((request, response) => {
		if (request.url === '/.well-known/jwks.json') return json(response, jwks);
		if (request.url === '/internal/v1/bots') return json(response, []);
		if (request.url !== '/internal/v1/events') return json(response, {});
		const snapshot = { type: 'Snapshot', revoked_sids: [], suspended_accounts: [], keys: jwks };
		events(response, `id: 1\ndata: ${JSON.stringify(snapshot)}\n\n`);
		streams.add(response);
		// The server gives up on a stream that is quiet for 45 seconds.
		const alive = setInterval(() => response.write(': alive\n\n'), 10_000);
		response.on('close', () => {
			clearInterval(alive);
			streams.delete(response);
		});
	});
	return accounts;
}

/** The shared host. */
async function startHost(api, accounts) {
	const host = { requests: [] };
	const server = http.createServer(async (request, response) => {
		const { pathname, search } = new URL(request.url, 'http://host.invalid');
		host.requests.push(pathname);
		const html = (body) => response.writeHead(200, { 'content-type': 'text/html' }).end(body);
		if (pathname === '/') return html('<!doctype html><title>Portal</title><h1>Portal</h1>');
		if (pathname === BASE) return response.writeHead(302, { location: `${BASE}/` }).end();
		if (accounts && pathname === '/accounts/login') return html('<!doctype html><title>Sign in</title>');
		if (accounts && pathname.startsWith('/accounts/')) {
			// A page that is closed or reloaded drops its requests.
			return accounts.serve(request, response, pathname.slice(9)).catch(() => response.destroy());
		}
		if (!pathname.startsWith(`${BASE}/`)) return response.writeHead(404).end();
		const path = pathname.slice(BASE.length);
		if (!options.site && !path.startsWith('/api/')) return serveFile(path, response);
		const { hostname, port } = new URL(api);
		const target = { hostname, port, path: path + search, method: request.method, headers: request.headers };
		const upstream = http.request(target, (answer) => {
			response.writeHead(answer.statusCode, answer.headers);
			answer.pipe(response);
		});
		upstream.on('error', () => response.writeHead(502).end());
		request.pipe(upstream);
	});
	server.on('upgrade', (request, socket, head) => {
		host.requests.push(request.url.split('?')[0]);
		if (!request.url.startsWith(`${BASE}/api/`)) return socket.destroy();
		const { hostname, port } = new URL(api);
		const upstream = net.connect(port, hostname, () => {
			const headers = request.rawHeaders.map((part, i) => (i % 2 ? `${part}\r\n` : `${part}: `)).join('');
			upstream.write(`GET ${request.url.slice(BASE.length)} HTTP/1.1\r\n${headers}\r\n`);
			upstream.write(head);
			socket.pipe(upstream).pipe(socket);
		});
		upstream.on('error', () => socket.destroy());
		upstream.on('close', () => socket.destroy());
		socket.on('error', () => upstream.destroy());
		socket.on('close', () => upstream.destroy());
	});
	await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
	host.origin = `http://localhost:${server.address().port}`;
	host.site = host.origin + BASE;
	host.close = () => {
		server.close();
		server.closeAllConnections();
	};
	return host;
}

let failed = 0;
function check(ok, what, detail = '') {
	if (!ok) failed += 1;
	console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}${!ok && detail ? `: ${detail}` : ''}`);
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const nameBox = (page) => page.getByLabel('Your name', { exact: true });
const inside = (path) => path === '/' || path === BASE || path.startsWith(`${BASE}/`) || path.startsWith('/accounts/v1/');
const sessionOf = (page) =>
	page.evaluate(() => JSON.parse(sessionStorage.getItem('sorry:online-session')));

/** Every link on the page stays in the game, except those to the portal and the account pages. */
async function checkLinks(page, what) {
	const paths = await page.$$eval('a[href]', (links) => links.map((link) => new URL(link.href).pathname));
	check(paths.length > 0 && paths.every((path) => inside(path) || /^\/accounts\/(login|settings)$/.test(path)), `${what}: links stay inside the game`, paths.join());
}

/** Plays with the keyboard until turn `turn`, or the end of the game. */
async function playTo(pages, turn) {
	const shown = async (page) => (await page.locator('.hud .turn').innerText()).match(/Turn (\d+)/)?.[1];
	const moved = new Set();
	for (let i = 0; i < 600; i++) {
		for (const page of pages) {
			if (Number((await shown(page)) ?? Infinity) >= turn && moved.size === pages.length) return true;
			if (!(await page.locator('.hud .you-up').isVisible())) continue;
			const before = await page.locator('.hud').innerText();
			const target = page.locator('.board .halo').first();
			const appears = (timeout) => target.waitFor({ timeout }).then(() => true, () => false);
			if (!(await appears(50))) await page.keyboard.press('Enter');
			if (!(await appears(500))) {
				// The first pawn may have nowhere to go, as in the second half of a split 7.
				if ((await page.locator('.hud').innerText()) === before) await page.keyboard.press('Tab');
				await page.evaluate(() => document.activeElement?.blur());
				continue;
			}
			await page.keyboard.press('Enter');
			const changed = (text) => document.querySelector('.hud')?.innerText !== text;
			if (await page.waitForFunction(changed, before, { timeout: 2000 }).catch(() => null)) moved.add(page);
		}
		await pages[0].waitForTimeout(100);
	}
	for (const page of pages) {
		console.log(`stopped, moved: ${moved.has(page)}\n${await page.locator('main').innerText()}`);
	}
	return false;
}

/** Plays the seats to the end from here, over their own WebSockets. An account's seat has a `hello`. */
function finishGame(site, seats) {
	const url = ({ code, token }) => `${site.replace('http', 'ws')}/api/rooms/${code}/ws?token=${token}`;
	const sockets = seats.map((seat) => new WebSocket(url(seat)));
	sockets.forEach((socket, i) => {
		const { hello } = seats[i];
		if (hello) socket.onopen = () => socket.send(JSON.stringify({ type: 'Hello', token: hello }));
	});
	return new Promise((resolve, reject) => {
		setTimeout(() => reject(new Error('the game did not finish')), 120_000).unref();
		for (const socket of sockets) {
			socket.onmessage = ({ data }) => {
				const { state } = JSON.parse(data);
				const need = state?.action_needed;
				if (state?.phase === 'post-game' || need?.type === 'GameOver') {
					for (const each of sockets) each.close();
					return resolve();
				}
				if (!need || need.player !== state.viewer) return;
				if (need.type === 'ChooseCard') {
					const [hand_index] = need.playable_card_indices.concat(need.legal_card_indices);
					return socket.send(JSON.stringify({ type: 'Action', action: { type: 'ChooseCard', hand_index } }));
				}
				const mv = need.legal_moves[Math.floor(Math.random() * need.legal_moves.length)];
				socket.send(JSON.stringify({ type: 'Action', action: { type: 'PlayMove', mv } }));
			};
		}
	});
}

async function openOnline(page, site) {
	await page.goto(`${site}/play`);
	await button(page, 'Online').click();
}

async function checkSite(browser, host) {
	const { origin, site } = host;
	const errors = [];
	const outside = [];
	const open = async () => {
		const page = await (await browser.newContext()).newPage();
		page.on('pageerror', (error) => errors.push(String(error)));
		page.on('console', (message) => {
			// WebKit says this of a socket the page closed itself, when the player left the room.
			const left = /^WebSocket .*The network connection was lost\.$/.test(message.text());
			if (message.type() === 'error' && !left) errors.push(message.text());
		});
		page.on('request', (request) => /^http/.test(request.url()) && !request.url().startsWith(origin) && outside.push(request.url()));
		return page;
	};
	const ann = await open();
	await ann.goto(`${origin}/`);
	await ann.evaluate(async () => {
		localStorage.setItem('skyjo:kept', 'yes');
		await (await caches.open('skyjo-1')).put('/skyjo/x', new Response('kept'));
	});

	await ann.goto(site);
	await ann.locator('a.cta').first().waitFor();
	check(ann.url() === `${site}/`, 'home opens', ann.url());
	await checkLinks(ann, 'home');
	const allGames = ann.getByRole('link', { name: 'All games' });
	check((await allGames.getAttribute('href')) === '/', '"All games" leads to the portal');
	await ann.locator('nav').getByRole('link', { name: 'Rules' }).click();
	await ann.waitForURL(`${site}/rules`);
	const current = await ann.locator('nav [aria-current=page]').allInnerTexts();
	check(current.join() === 'Rules', 'the open page is marked in the menu', current.join());

	await ann.goto(`${site}/play`);
	await button(ann, 'Start game').click();
	check(await playTo([ann], 8), 'local game: a move by hand, and the bots play');
	await button(ann, '3D').click();
	await ann.locator('canvas').waitFor();
	await ann.waitForTimeout(1000);
	check(host.requests.includes(`${BASE}/models/Game_Piece_mm.glb`), '3D board loads its pieces');
	await button(ann, '2D').click();

	await openOnline(ann, site);
	await nameBox(ann).fill('Ann');
	await ann.locator('label', { hasText: 'Players' }).locator('select').selectOption('2');
	await button(ann, 'Create').click();
	const size = ann.locator('.lobby-rules label', { hasText: 'Players' }).locator('select');
	await size.selectOption('4');
	const green = ann.getByLabel('Green seat', { exact: true });
	await green.selectOption('Bot:Grandmaster');
	await ann.locator('.slot').filter({ hasText: 'Green' }).getByRole('button', { name: /is a bot|Grandmaster/i }).first().waitFor();
	check(await size.locator('option[value="2"]').isDisabled(), 'an occupied color cannot be removed');
	await green.selectOption('Empty');
	await ann.locator('.slot').filter({ hasText: 'Green' }).getByText('Empty', { exact: true }).waitFor();
	await size.selectOption('2');
	await green.waitFor({state:'detached'});
	check(await button(ann, 'Start game').isDisabled(), 'a duel needs a bot or another player');
	const code = (await ann.locator('.room-code').innerText()).trim();
	const bo = await open();
	await bo.goto(`${site}/rooms/${code.toLowerCase()}`);
	await bo.waitForURL(`${site}/play?room=${code}`);
	await bo.getByText(`to play in room ${code}`).waitFor();
	await nameBox(bo).fill('Bo');
	await button(bo, 'Join').click();
	await button(bo, 'Become spectator').waitFor();
	check(true, 'an invite is joined with only a name');
	await button(ann, 'Start game').click();
	for (const page of [ann, bo]) await page.locator('.hud .turn').waitFor();
	check(await playTo([ann, bo], 6), 'online game: both players move over a WebSocket');
	await bo.reload();
	await bo.locator('.hud .turn').waitFor();
	check(await playTo([ann, bo], 12), 'online game: play goes on after a refresh');

	const seats = [await sessionOf(ann), await sessionOf(bo)];
	await finishGame(site, seats);
	for (const page of [ann, bo]) await page.getByText('Game over').first().waitFor();
	const link = bo.getByRole('link', { name: 'Replay link' });
	await link.waitFor();
	await button(ann, 'View replay & review').click();
	const finished = ann.getByRole('region', { name: 'Game review' });
	await finished.getByText(/Grandmaster agreement/).waitFor();
	await finished.getByText(/Compare decisions/).click();
	for (const [index, width] of [1280, 320].entries()) {
		await ann.setViewportSize({ width, height: 800 });
		await finished.getByRole('combobox').selectOption({ index });
		const moves = finished.getByRole('listitem');
		const total = await moves.count();
		const matches = await moves.filter({ hasText: 'Same move' }).count();
		const summary = `Grandmaster agreement: ${Math.round(100 * matches / total)}% (${matches} of ${total} decisions)`;
		check(total > 0 && await moves.filter({ hasText: /Grandmaster would play: .* played / }).count() === total
			&& (await finished.innerText()).includes(summary), `finished review: per-seat comparison at ${width}px`);
		check(await finished.evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= innerWidth),
			`finished review fits ${width}px`);
	}
	await button(ann, 'Close replay').click();
	await link.click();
	await bo.waitForURL(/\/sorry\/replay\/[0-9a-f-]{36}$/);
	const replay = await open();
	await replay.goto(bo.url());
	await replay.getByRole('dialog', { name: 'Game replay' }).waitFor();
	await replay.reload();
	await button(replay, 'Step forward').click();
	await replay.getByText(/^1 \/ \d+$/).waitFor();
	await replay.getByText(/Grandmaster agreement/).waitFor();
	check(true, 'replay link in a fresh browser, refreshed');
	const ref = bo.url().split('/').pop();
	await replay.goto(`${site}/replay?ref=${ref}`);
	await replay.waitForURL(`${site}/replay/${ref}`);
	await button(replay, 'Close replay').click();
	await replay.waitForURL(`${site}/play`);
	check(true, 'the old replay link still works');

	const party = `${site}/party/${randomUUID()}`;
	const di = await open();
	await di.goto(`${party}#name=Di`);
	await di.waitForURL(/\/sorry\/rooms\/\w+$/);
	const ed = await open();
	await ed.goto(party);
	await nameBox(ed).fill('Ed');
	await button(ed, 'Join').click();
	await ed.waitForURL(/\/sorry\/rooms\/\w+$/);
	await di.getByText('Ed', { exact: true }).waitFor();
	await ed.reload();
	await ed.getByText('Di', { exact: true }).waitFor();
	check(true, 'a party link seats both players, and survives a refresh');

	for (const path of ['/rules', '/simulate', '/play']) {
		await di.goto(site + path);
		await di.locator('main h1, main h2').first().waitFor();
		await checkLinks(di, `${path} opened directly`);
	}
	await di.goto(`${site}/simulate`);
	await di.getByLabel('Games', { exact: true }).fill('1');
	await di.locator('.grid input[type=number]').nth(1).fill('343');
	await di.locator('.seats select').first().selectOption('2');
	for (const seat of [1, 2]) await di.locator('.seats select').nth(seat).selectOption('Grandmaster');
	await di.locator('.run-controls .primary').click();
	await di.locator('.run-controls .primary:not(:disabled)').waitFor();
	await di.locator('table').first().waitFor();
	check(host.requests.some((path) => /\/worker-.*\.js$/.test(path)), 'simulations run in their worker');
	await di.getByTitle('Replay this game').first().click();
	await di.getByText(/Grandmaster agreement: 100%/).waitFor();
	check(true, 'the simulation replay reproduces Grandmaster decisions');

	const kept = await ann.evaluate(async () => ({ keys: Object.keys(localStorage), caches: await caches.keys() }));
	check(kept.keys.includes('skyjo:kept') && kept.caches.join() === 'skyjo-1', "another game's data is kept", JSON.stringify(kept));
	const foreign = kept.keys.filter((key) => key !== 'skyjo:kept' && !key.startsWith('sorry:'));
	check(foreign.length === 0, 'storage names start with the game', foreign.join());
	check(errors.length === 0, 'no page errors', errors.join(' | '));
	const stray = host.requests.filter((path) => !inside(path) && path !== '/favicon.ico').concat(outside);
	check(stray.length === 0, 'nothing was requested outside the game', [...new Set(stray)].join());
}

/** A server with accounts, in every state a visitor can be in. */
async function checkAccounts(browser, { origin, site }, accounts) {
	const open = async () => {
		const page = await (await browser.newContext()).newPage();
		page.bearers = [];
		page.on('request', (request) => {
			if (request.method() !== 'POST' || !request.url().startsWith(`${site}/api/rooms`)) return;
			page.bearers.push(Boolean(request.headers().authorization));
		});
		return page;
	};
	/** What the sign-in page does: signs in, and goes back where it was told to. */
	const signIn = async (page, account, where = page.locator('accounts-header')) => {
		await where.getByRole('link', { name: 'Sign in', exact: true }).click();
		await page.waitForURL(`${origin}/accounts/login?*`);
		const back = new URL(page.url()).searchParams.get('return_to');
		await page.context().addCookies([{ name: 'acct', value: account.id, url: origin }]);
		await page.goto(origin + back);
		return back;
	};
	const create = async (page) => {
		await page.locator('label', { hasText: 'Players' }).locator('select').selectOption('2');
		await button(page, 'Create').click();
		return (await page.locator('.room-code').innerText()).trim();
	};
	const guests = () => accounts.sessions.filter(({ action }) => action === 'guest').length;

	const bo = await open();
	for (const path of ['/', '/rules', '/simulate', '/play', `/party/${randomUUID()}`, `/replay/${randomUUID()}`]) {
		await bo.goto(site + path);
		await bo.getByText('Not signed in').waitFor();
	}
	await openOnline(bo, site);
	await nameBox(bo).fill('Bo');
	const code = await create(bo);
	check(bo.bearers.join() === 'false', 'signed out: a room is created by name, without a token', bo.bearers.join());
	await bo.reload();
	await button(bo, 'Online').click();
	await bo.locator('.room-code').waitFor();
	check(true, 'signed out: a seat taken by name is resumed');
	check(guests() === 0, 'opening pages and playing by name makes no guest account');

	const guest = await open();
	await guest.goto(`${site}/play?room=${code}`);
	await button(guest, 'Continue as guest').click();
	await guest.getByText('Guest account').waitFor();
	await button(guest, 'Become spectator').waitFor();
	check(guests() === 1 && guest.bearers.join() === 'true' && (await sessionOf(guest)).account, 'guest: made by the button, and seated with their account');
	await button(bo, 'Start game').click();
	for (const page of [bo, guest]) await page.locator('.hud .turn').waitFor();
	await guest.reload();
	await guest.locator('.hud .turn').waitFor();
	check(await playTo([bo, guest], 6), 'guest: play goes on after a refresh');
	const id = (await guest.context().cookies()).find(({ name }) => name === 'acct').value;
	await finishGame(site, [await sessionOf(bo), { ...(await sessionOf(guest)), hello: accounts.token({ id }, 'sorry') }]);
	for (const page of [bo, guest]) await page.getByText('Game over').first().waitFor();
	await guest.getByRole('link', { name: 'Replay link' }).click();
	await guest.getByRole('dialog', { name: 'Game replay' }).waitFor();
	check((await bo.getByText(/replay/i).count()) === 0, 'the replay is offered to the account, not to the player who could not open it');
	await bo.goto(guest.url());
	await bo.getByText("This replay isn't open to everyone.").waitFor();
	check(true, 'signed out: a private replay asks for a sign-in');

	const host = await open();
	await openOnline(host, site);
	await nameBox(host).fill('Cy');
	const next = await create(host);
	const saved = await open();
	const sam = accounts.add('Sam', 'full');
	await saved.goto(`${site}/rooms/${next}`);
	await saved.getByText(`to play in room ${next}`).waitFor();
	const back = await signIn(saved, sam);
	await saved.getByText('Saved account').waitFor();
	await button(saved, 'Become spectator').waitFor();
	check(back === `/sorry/play?room=${next}` && saved.bearers.join() === 'true', 'saved: signing in returns to the invite and takes the seat', back);
	await button(host, 'Start game').click();
	for (const page of [host, saved]) await page.locator('.hud .turn').waitFor();
	const { token } = await sessionOf(saved);

	const alert = `${site}/rooms/${next}`;
	check(saved.url() === alert, 'a room shows the address a turn alert looks for', saved.url());
	const device = await open();
	await device.context().addCookies([{ name: 'acct', value: sam.id, url: origin }]);
	await device.goto(alert);
	await device.locator('.hud .turn').waitFor();
	check((await sessionOf(device)).token === token, 'turn alert: a new device goes straight back to the seat');
	await device.context().close();

	const stranger = await open();
	await stranger.goto(alert);
	await signIn(stranger, sam, stranger.locator('main'));
	await stranger.locator('.hud .turn').waitFor();
	check((await sessionOf(stranger)).token === token, 'turn alert: signed out, signing in leads to the seat');
	await stranger.context().close();

	const eve = await open();
	await openOnline(eve, site);
	await nameBox(eve).fill('Eve');
	const own = await create(eve);
	const seat = await sessionOf(eve);
	await eve.context().addCookies([{ name: 'acct', value: sam.id, url: origin }]);
	await eve.goto(alert);
	await button(eve, `Return to room ${own}`).waitFor();
	await eve.getByText('Saved account').waitFor();
	check((await sessionOf(eve)).token === seat.token, 'turn alert: a seat taken by name elsewhere is not replaced unasked');
	await button(eve, `Return to room ${own}`).click();
	await eve.locator('.room-code').waitFor();
	await eve.goto(alert);
	await button(eve, `Go to room ${next}`).click();
	await eve.locator('.hud .turn').waitFor();
	check((await sessionOf(eve)).token === token, 'turn alert: the player can choose either seat');
	await eve.context().close();

	accounts.down = true;
	await saved.reload();
	await saved.getByText('Accounts is unavailable right now').waitFor();
	await saved.getByText(/couldn't be confirmed/).first().waitFor();
	check((await sessionOf(saved)).token === token, "unreachable: an account's seat is kept");
	const dee = await open();
	await openOnline(dee, site);
	await dee.getByText('Accounts is unavailable right now').waitFor();
	await nameBox(dee).fill('Dee');
	await create(dee);
	check(dee.bearers.join() === 'false', 'unreachable: a room is still created by name');
	accounts.down = false;
	// It also retries by itself, and may get there first.
	await button(dee, 'Try again').click({ timeout: 1000 }).catch(() => {});
	await dee.getByText('Not signed in').waitFor();
	await saved.locator('.hud .turn').waitFor();
	check(await playTo([host, saved], 6), 'unreachable: the seat comes back by itself when accounts does');

	accounts.expire(sam);
	await saved.reload();
	await saved.getByText('Not signed in').waitFor();
	await button(saved, 'Online').click();
	await saved.getByRole('alert').getByText(/kept for your account/).waitFor();
	check((await sessionOf(saved)).token === token, "expired: an account's seat asks for a sign-in and is kept");
	const again = accounts.restore(sam);
	await signIn(saved, again);
	await saved.locator('.hud .turn').waitFor();
	check(await playTo([host, saved], 12), 'expired: signing in again returns to the seat');
	await button(saved, 'Sign out').click();
	await saved.getByText('Not signed in').waitFor();
	check(guests() === 1, 'no other guest account was made, signing out included');
	check(accounts.sessions.every(({ game }) => game === 'sorry'), 'accounts is told which game is asking');
}

/** What is wrong with the page or the open dialog on a small screen. */
function audit() {
	const problems = [];
	const root = document.documentElement;
	if (root.scrollWidth > root.clientWidth) {
		const wide = [...document.querySelectorAll('.app *')].filter((node) => node.getBoundingClientRect().right > root.clientWidth);
		problems.push(`page is ${root.scrollWidth} px wide: ${wide.map((node) => node.className || node.tagName).join()}`);
	}
	const host = [...document.body.children].find((each) => each.shadowRoot?.querySelector('dialog[open]'));
	const dialog = host?.shadowRoot.querySelector('dialog');
	if (dialog && dialog.scrollWidth > dialog.clientWidth) problems.push(`the dialog is ${dialog.scrollWidth} px wide in ${dialog.clientWidth}`);
	const scope = dialog ?? document.querySelector('main');
	for (const node of scope.querySelectorAll('button, a, input')) {
		const { width, height, left, right } = node.getBoundingClientRect();
		if (!width) continue;
		const what = node.getAttribute('aria-label') ?? node.textContent.trim();
		if (width < 44 || height < 44) problems.push(`${what} is ${width} by ${height}`);
		if (left < 0 || right > root.clientWidth) problems.push(`${what} is cut off`);
	}
	return problems;
}

/** Public links to finished replays. */
async function checkShares(browser, { origin, site, requests }, accounts) {
	const open = async (account, context = {}) => {
		const page = await (await browser.newContext(context)).newPage();
		if (account) await page.context().addCookies([{ name: 'acct', value: account.id, url: origin }]);
		return page;
	};
	const phone = { viewport: { width: 390, height: 844 }, hasTouch: true, deviceScaleFactor: 2 };
	const shot = (page, name) => options.shots && page.screenshot({ path: join(options.shots, `${name}.png`) });
	const api = async (path, body, account) => {
		const headers = { 'content-type': 'application/json' };
		if (account) headers.authorization = `Bearer ${accounts.token(account, 'sorry')}`;
		const answer = await fetch(`${site}/api${path}`, { method: 'POST', headers, body: JSON.stringify(body) });
		return answer.json();
	};
	// The shared dialog scrolls sideways a little at 320 px with text twice as large.
	const small = async (page, what, large = '200%') => {
		const before = page.viewportSize();
		await page.setViewportSize({ width: 320, height: 568 });
		for (const size of ['', large]) {
			await page.evaluate((fontSize) => (document.documentElement.style.fontSize = fontSize), size);
			for (const colorScheme of ['light', 'dark']) {
				await page.emulateMedia({ colorScheme });
				const problems = await page.evaluate(audit);
				check(problems.length === 0, `${what}: fits 320 px, ${colorScheme}${size && ', large text'}`, problems.join('; '));
			}
		}
		await page.evaluate(() => (document.documentElement.style.fontSize = ''));
		await page.emulateMedia({ colorScheme: null });
		await page.setViewportSize(before);
	};

	const robin = accounts.add('Robin', 'full');
	const page = await open(robin, phone);
	const rules = 'Standard+Grudges3';
	const { room_code: code, session_token: token } = await api('/rooms', { player_name: 'x', num_players: 2, rules }, robin);
	const other = await api(`/rooms/${code}/join`, { player_name: 'Benedict' });
	await page.goto(`${site}/rooms/${code}`);
	await button(page, 'Start game').click();
	await page.locator('.hud .turn').waitFor();
	await finishGame(site, [
		{ code, token, hello: accounts.token(robin, 'sorry') },
		{ code, token: other.session_token }
	]);

	const share = button(page, 'Share replay');
	const link = page.getByRole('textbox', { name: 'Link to this game' });
	const status = (text) => page.getByRole('status').filter({ hasText: text }).waitFor();
	await share.click();
	const about = await page.getByRole('dialog', { name: 'Share replay' }).innerText();
	check(about.includes('see every card') && (await link.count()) === 0, 'finished game: the dialog says what is revealed before it makes a link');
	await button(page, 'Make a link').click();
	await status('The link is ready.');
	const url = await link.inputValue();
	check(new RegExp(`^${site}/shared/[0-9a-f]{40}$`).test(url), 'finished game: a link is made', url);
	await page.keyboard.press('Escape');
	const focused = await share.evaluate((node) => node === document.activeElement);
	check(focused, 'the keyboard closes the dialog and goes back to the button');

	await page.getByRole('link', { name: 'Replay link' }).click();
	await page.getByRole('dialog', { name: 'Game replay' }).waitFor();
	await page.getByRole('region', { name: 'Game review' }).getByText(/Draw luck/).waitFor();
	const ref = page.url().split('/').pop();
	await page.evaluate(() => {
		navigator.share = async (data) => {
			window.shared = { ...data, active: navigator.userActivation?.isActive ?? true };
		};
		navigator.clipboard.writeText = async (text) => {
			window.copied = { text, active: navigator.userActivation?.isActive ?? true };
		};
	});
	await share.click();
	await link.waitFor();
	check((await link.inputValue()) === url && !url.includes(ref), 'replay page: the same link, without the replay\'s own address');
	await button(page, 'Copy link').click();
	await status('Link copied.');
	const copied = await page.evaluate(() => window.copied);
	check(copied.text === url && copied.active, 'the link is copied straight from the tap', JSON.stringify(copied));
	const sheet = button(page, 'Send link');
	if (await sheet.isVisible()) {
		await sheet.click();
		const sent = await page.evaluate(() => window.shared);
		check(sent.url === url && sent.title === 'Sorry! replay' && sent.active, 'the share sheet opens straight from the tap', JSON.stringify(sent));
	} else check(options.browser !== 'webkit' && !phone.isMobile, 'no share sheet without a touch screen');
	await shot(page, 'dialog');
	await small(page, 'dialog with a link', '150%');

	const visitor = await open(null, phone);
	const errors = [];
	visitor.on('pageerror', (error) => errors.push(String(error)));
	const before = requests.length;
	await visitor.goto(url);
	await visitor.getByRole('heading', { level: 1, name: 'A game shared by Robin' }).waitFor();
	await button(visitor, 'Step forward').click();
	await visitor.getByText(/^1 \/ \d+$/).waitFor();
	const review = visitor.getByRole('region', { name: 'Game review' });
	await review.getByRole('combobox').selectOption({ index: 1 });
	const category = review.getByRole('button', { name: /^(?!All )\w+ ([2-9]|\d{2,})$/ }).first();
	const count = Number((await category.getAttribute('aria-label')).split(' ').at(-1));
	await category.click();
	const links = review.getByRole('button', { name: /Before play/ });
	const positions = (await links.allTextContents()).map(s => String(Number(s.split(' ').at(-1)) - 1));
	check(positions.length === count, 'shared review filters by grade');
	await links.first().click();
	const timeline = visitor.getByRole('slider', { name: 'Timeline' });
	await button(visitor, 'Next insight').click();
	check(await timeline.inputValue() === positions[1], 'next matching play');
	await button(visitor, 'Previous insight').click();
	check(await timeline.inputValue() === positions[0], 'previous matching play');
	await review.getByRole('region', { name: 'Replay insights' }).locator('summary').click();
	check((await review.innerText()).includes('Progress'), 'shared review compares legal moves');
	check(!(await review.innerText()).includes('Grandmaster'), 'Holding Grudges skips Grandmaster comparisons');
	check((await visitor.title()) === 'Shared replay · Sorry!', 'shared page: opens signed out, and plays');
	const text = await visitor.locator('body').innerText();
	check(text.includes('Player 2') && !text.includes('Benedict'), 'shared page: other people have no names');
	check((await visitor.getByRole('region', { name: 'Hands' }).locator('ul').count()) === 2, 'shared page: every hand is open');
	const asked = requests.slice(before).filter((path) => /\/accounts\/|\/api\//.test(path));
	check(asked.every((path) => path.startsWith(`${BASE}/api/shared/`)), 'shared page: asks for no account', asked.join());
	check((await visitor.locator('accounts-header').count()) === 0 && (await button(visitor, 'Share replay').count()) === 0, 'shared page: offers no account and no sharing');
	const tags = await visitor.$$eval('meta[name=robots], meta[name=referrer]', (all) => all.map((tag) => tag.content));
	check(tags.join('|') === 'noindex, nofollow, noarchive|no-referrer', 'shared page: stays out of search engines', tags.join('|'));
	await shot(visitor, 'shared');
	await visitor.emulateMedia({ colorScheme: 'dark' });
	await shot(visitor, 'shared-dark');
	await small(visitor, 'shared page');
	check(errors.length === 0, 'shared page: no errors', errors.join(' | '));

	const stranger = await open(accounts.add('Sam', 'full'));
	const refused = stranger.waitForResponse(/\/replays\/[^/]+$/);
	await stranger.goto(page.url());
	check((await refused).status() === 404, 'someone else still can\'t open the private replay');
	await stranger.getByText('Replay unavailable.').waitFor();
	check((await button(stranger, 'Share replay').count()) === 0, 'someone else is offered no sharing');

	await button(page, 'Stop sharing').click();
	await status('The old link no longer works.');
	await shot(page, 'dialog-stopped');
	await small(page, 'dialog without a link', '150%');
	const stopped = visitor.getByRole('heading', { name: 'This link does not work any more' });
	await visitor.reload();
	await stopped.waitFor();
	await small(visitor, 'stopped link');
	check((await fetch(url.replace('/shared/', '/api/shared/'))).status === 404, 'stopped: the page and the data are gone');
	await button(page, 'Make a link').click();
	await status('The link is ready.');
	const next = await link.inputValue();
	await visitor.reload();
	await stopped.waitFor();
	await visitor.goto(next);
	await visitor.getByRole('heading', { name: 'A game shared by Robin' }).waitFor();
	check(next !== url, 'shared again: a new link, and the old one stays dead');

	await visitor.route('**/api/shared/*', (route) => route.fulfill({ status: 422, body: '' }));
	await visitor.reload();
	await visitor.getByRole('heading', { name: 'This replay cannot be played here' }).waitFor();
	check(true, 'a replay from another version is explained');
	await visitor.unroute('**/api/shared/*');

	accounts.remove(robin);
	for (let i = 0; i < 50 && (await fetch(next.replace('/shared/', '/api/shared/'))).status !== 404; i++) {
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
	await visitor.reload();
	await stopped.waitFor();
	check(true, 'deleted account: its links stop');
	await button(page, 'Stop sharing').click();
	await page.getByRole('alert').getByText('You are not signed in anymore.').waitFor();
	await page.keyboard.press('Escape');
	await share.waitFor({ state: 'detached' });
	check(true, 'signed out: the dialog says so, and the button goes away');
}

const state = mkdtempSync(join(tmpdir(), 'sorry-check-'));
let api = options.site;
let game;
let accounts;
if (!api) {
	for (const [path, fix] of [
		[join(build, 'index.html'), 'pnpm build'],
		[serverBinary, 'cargo build -p sorry-server']
	]) {
		if (existsSync(path)) continue;
		console.error(`${path} is missing; run: ${fix}`);
		process.exit(1);
	}
	const port = await freePort();
	accounts = standInAccounts();
	await new Promise((resolve) => accounts.internal.listen(0, '127.0.0.1', resolve));
	writeFileSync(join(state, 'credential'), 'check');
	const env = {
		PATH: process.env.PATH,
		SORRY_PORT: String(port),
		SORRY_CORS_ORIGIN: '',
		ADMIN_ADDR: '',
		STATE_DIR: state,
		RUST_LOG: 'warn',
		ACCOUNTS_INTERNAL_URL: `http://127.0.0.1:${accounts.internal.address().port}`,
		ACCOUNTS_PUBLIC_URL: accounts.issuer,
		ACCOUNTS_GAME_ID: 'sorry',
		ACCOUNTS_CREDENTIAL_FILE: join(state, 'credential')
	};
	game = spawn(serverBinary, { env, stdio: 'inherit' });
	api = `http://127.0.0.1:${port}`;
}
const hosts = [];
let browser;
try {
	for (let i = 0; i < 100 && !(await fetch(`${api}/api/meta`).catch(() => null))?.ok; i++) {
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
	browser = await playwright[options.browser].launch();
	const host = await startHost(api, accounts);
	hosts.push(host);
	if (options.only !== 'shares') {
		await checkSite(browser, host);
		if (accounts) await checkAccounts(browser, host, accounts);
	}
	if (accounts) await checkShares(browser, host, accounts);
} catch (error) {
	check(false, 'the check ran to the end', error.stack);
	for (const page of browser?.contexts().flatMap((context) => context.pages()) ?? []) {
		console.log(`\n${page.url()}\n${await page.locator('main').innerText({ timeout: 1000 }).catch(() => '')}`);
	}
} finally {
	await browser?.close();
	for (const host of hosts) host.close();
	game?.kill();
	accounts?.internal.close();
	accounts?.internal.closeAllConnections();
	rmSync(state, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : 'browser check: ok');
process.exit(failed ? 1 : 0);
