// Runs docker/nginx.conf in a real nginx, sends it private links in every way that can end up in a
// log, and fails if one does. Needs nginx; NGINX_BIN names the binary.
//
//   pnpm check:nginx
import { spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const conf = readFileSync(fileURLToPath(new URL('../../docker/nginx.conf', import.meta.url)), 'utf8');
const SECRET = 'S3CRET';
const dir = mkdtempSync(join(tmpdir(), 'sorry-nginx-'));
const logs = join(dir, 'logs');
const html = join(dir, 'html');

const listen = (server) =>
	new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));
async function freePort() {
	const probe = net.createServer();
	const port = await listen(probe);
	await new Promise((resolve) => probe.close(resolve));
	return port;
}

/** Sends `text` as it is, and resolves with the status and headers it gets. */
function send(port, text) {
	return new Promise((resolve, reject) => {
		let answer = '';
		const socket = net.connect(port, '127.0.0.1', () => socket.write(text));
		socket.on('data', (data) => (answer += data));
		socket.on('close', () =>
			resolve({ status: Number(answer.split(' ')[1]), head: answer.split('\r\n\r\n')[0].toLowerCase() })
		);
		socket.on('error', reject);
	});
}

const get = (path, headers = '') =>
	`GET ${path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nReferer: https://x/sorry/shared/${SECRET}?token=${SECRET}\r\n${headers}\r\n`;
const ws = `/api/rooms/ABCDE/ws?token=${SECRET}`;

let failed = 0;
function check(ok, what) {
	if (!ok) failed += 1;
	console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`);
}

const backend = http.createServer((request, response) =>
	response.writeHead(request.url.includes('/shared/') ? 404 : 200).end()
);
let nginx;
try {
	for (const path of [logs, html]) mkdirSync(path);
	writeFileSync(join(html, 'index.html'), 'app');
	const port = await freePort();
	const site = conf
		.replace('backend:8080', `127.0.0.1:${await listen(backend)}`)
		.replace('listen 80 ', `listen 127.0.0.1:${port} `)
		.replace(/.*listen \[::\].*\n/, '')
		.replace('/usr/share/nginx/html', html)
		.replaceAll('/var/log/nginx', logs);
	const temp = ['client_body', 'proxy', 'fastcgi', 'uwsgi', 'scgi']
		.map((name) => `${name}_temp_path ${join(dir, name)};`)
		.join(' ');
	writeFileSync(
		join(dir, 'nginx.conf'),
		`daemon off; pid ${dir}/pid; error_log ${logs}/error.log notice; events {}\nhttp { ${temp}\n${site}\n}`
	);
	nginx = spawn(process.env.NGINX_BIN ?? 'nginx', ['-p', dir, '-c', join(dir, 'nginx.conf')], { stdio: 'inherit' });
	nginx.on('error', (error) => {
		console.error(`nginx did not start: ${error.message}`);
		process.exit(1);
	});
	for (let i = 0; i < 50 && !(await send(port, get('/')).catch(() => null)); i++) {
		await new Promise((resolve) => setTimeout(resolve, 100));
	}

	const answers = async (status, what, text) => {
		const { status: got } = await send(port, text);
		check(got === status, `${what}: ${got}`);
	};
	for (const base of ['', '/sorry']) {
		await answers(200, `${base} seat token`, get(base + ws));
		await answers(200, `${base} shared page`, get(`${base}/shared/${SECRET}`));
		await answers(200, `${base} shared page with more after it`, get(`${base}/shared/${SECRET}/x?y=${SECRET}`));
		await answers(404, `${base} shared replay the server refuses`, get(`${base}/api/shared/${SECRET}`));
		await answers(200, `${base} shared page, encoded`, get(`${base}/%73hared/${SECRET}`));
		await answers(200, `${base} shared page, encoded slash`, get(`${base}/shared%2F${SECRET}`));

		const token = '0123456789abcdef0123456789abcdef01234567';
		const link = `\r\nlink: </sorry/api/shared/${token}>; rel="alternate"; type="application/json"`;
		const { head } = await send(port, get(`${base}/shared/${token}?x`));
		for (const header of [
			'cache-control: no-store',
			'referrer-policy: no-referrer',
			'x-content-type-options: nosniff',
			'x-robots-tag: noindex, nofollow, noarchive'
		]) {
			check(head.includes(`\r\n${header}`), `${base} shared page has ${header}`);
		}
		check(head.includes(link), `${base} shared page points to its data`);
		for (const bad of [token.slice(1), `${token}0`, `${token}%0d%0aX-Evil:%201`]) {
			const { head } = await send(port, get(`${base}/shared/${bad}`));
			check(!/\r\n(link|x-evil):/.test(head), `${base} no link header for ${bad.slice(35)}`);
		}
		const { head: other } = await send(port, get(`${base}/play`));
		check(!other.includes('x-robots-tag'), `${base} other pages can be found`);
	}
	await answers(404, 'missing build file', get(`/_app/x.js?token=${SECRET}`));
	await answers(413, 'body too large', get(ws, 'Content-Length: 9999999\r\n'));
	await answers(400, 'malformed request', `GET /shared/${SECRET}?token=${SECRET} HTTP/1.1\r\nbad\r\n\r\n`);
	await answers(414, 'address too long', get(`/shared/${SECRET}?token=${SECRET}${'x'.repeat(40_000)}`));
	backend.closeAllConnections();
	await new Promise((resolve) => backend.close(resolve));
	await answers(502, 'server down', get(ws));
	await answers(502, 'server down, shared replay', get(`/sorry/api/shared/${SECRET}`));

	const access = readFileSync(join(logs, 'access.log'), 'utf8');
	check(access.includes('"GET /api/rooms/ABCDE/ws" 502 502'), 'the access log says what failed');
	check(access.includes('"GET /sorry/api/shared/..." 502'), 'the access log shows shared links cut short');
	for (const file of readdirSync(logs)) {
		const lines = readFileSync(join(logs, file), 'utf8').split('\n');
		const leaks = lines.filter((line) => line.includes(SECRET));
		check(leaks.length === 0, `${file} has no private links${leaks.map((line) => `\n     ${line}`).join('')}`);
	}
} finally {
	nginx?.kill();
	backend.close();
	rmSync(dir, { recursive: true, force: true });
}
console.log(failed ? `${failed} failed` : 'nginx log check: ok');
process.exit(failed ? 1 : 0);
