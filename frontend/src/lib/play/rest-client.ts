import { parseReplayBundle, type ReplayBundle } from './replay-bundle.ts';

export interface CreateRoomRequest {
	player_name: string;
	num_players: number;
	rules?: string;
}
export interface CreateRoomResponse {
	room_code: string;
	session_token: string;
	player_index: number;
}

export interface JoinRoomRequest {
	player_name: string;
}
export interface JoinRoomResponse {
	session_token: string;
	player_index: number;
}

export interface JoinPartyRequest {
	player_name: string;
	/** Session this browser already has, to return to its seat. */
	session_token?: string;
}
export interface JoinPartyResponse extends JoinRoomResponse {
	room_code: string;
	created: boolean;
}

export interface SpectateRoomRequest {
	player_name: string;
}
export interface SpectateRoomResponse {
	session_token: string;
	spectator_index: number;
}

export interface RoomInfoResponse {
	room_code: string;
	num_players: number;
	rules: string;
	players_joined: number;
	phase: string;
}

export interface AccountsMeta {
	/** Browser-facing accounts origin (AccountsClient({ origin })). */
	public_url: string;
	/** Pool rated games report to, e.g. `sorry:ffa4-playout`. */
	rated_pool: string;
	/** Matchmaking pool for unrated games. */
	casual_pool: string;
	/** Variant and rules revision matchmaking requests must name. */
	variant: string;
	rules_version: string;
}

export interface MetaResponse {
	available_rules: string[];
	available_strategies: string[];
	/** Present only when the server has shared accounts enabled. */
	accounts?: AccountsMeta;
}

/** A room where the signed-in account holds a seat. */
export interface MyRoom {
	room_code: string;
	phase: string;
	player_index: number;
}

// Resolution order for the default server URL:
//   1. `VITE_SERVER_URL` (build-time override, baked into the bundle).
//   2. In Vite dev mode → `http://localhost:8080` so `pnpm dev` pairs with a
//      locally-running `cargo run` server on the SvelteKit-adjacent port.
//   3. In a browser → `window.location.origin`, so a production deploy served
//      at `https://sorry.example.com` talks to its own nginx, which proxies
//      `/api/*` back to the sorry-server container.
//   4. SSR / non-browser fallback → `http://localhost:8080`.
const viteEnv =
	typeof import.meta !== 'undefined'
		? (import.meta as unknown as {
				env?: { VITE_SERVER_URL?: string; DEV?: boolean };
			}).env
		: undefined;

export const DEFAULT_SERVER_URL =
	viteEnv?.VITE_SERVER_URL && viteEnv.VITE_SERVER_URL.trim() !== ''
		? viteEnv.VITE_SERVER_URL
		: viteEnv?.DEV
			? 'http://localhost:8080'
			: typeof window !== 'undefined'
				? window.location.origin
				: 'http://localhost:8080';

/** The server answered with an error; `body` is its text. */
export class ApiError extends Error {
	readonly status: number;
	readonly body: string;

	constructor(message: string, status: number, body: string) {
		super(message);
		this.status = status;
		this.body = body;
	}
}

async function rpc<T>(
	method: string,
	path: string,
	body?: unknown,
	base: string = DEFAULT_SERVER_URL,
	bearer?: string | null
): Promise<T> {
	const headers: Record<string, string> = {};
	if (body) headers['content-type'] = 'application/json';
	if (bearer) headers['authorization'] = `Bearer ${bearer}`;
	let res: Response;
	try {
		res = await fetch(`${base}${path}`, {
			method,
			headers,
			body: body ? JSON.stringify(body) : undefined
		});
	} catch (e) {
		throw new Error(
			`Could not reach ${base}. Start sorry-server (\`cd sorry-server && cargo run\`) or update the Server URL. (${e instanceof Error ? e.message : e})`
		);
	}
	if (!res.ok) {
		const text = await res.text().catch(() => '');
		throw new ApiError(`${method} ${path} → ${res.status} ${text}`, res.status, text);
	}
	return (await res.json()) as T;
}

// `bearer` is an accounts game token; when present the server binds the
// seat to that account (and takes the display name from it).
export function createRoom(req: CreateRoomRequest, base?: string, bearer?: string | null) {
	return rpc<CreateRoomResponse>('POST', '/api/rooms', req, base, bearer);
}

export function joinRoom(code: string, req: JoinRoomRequest, base?: string, bearer?: string | null) {
	return rpc<JoinRoomResponse>('POST', `/api/rooms/${code}/join`, req, base, bearer);
}

/** Open a party link: creates its room, or joins the one it already has. */
export function joinParty(id: string, req: JoinPartyRequest, base?: string, bearer?: string | null) {
	return rpc<JoinPartyResponse>('POST', `/api/party/${id}`, req, base, bearer);
}

/** The party's current room (404 when there is none). */
export function partyInfo(id: string, base?: string) {
	return rpc<RoomInfoResponse>('GET', `/api/party/${id}`, undefined, base);
}

export function spectateRoom(
	code: string,
	req: SpectateRoomRequest,
	base?: string,
	bearer?: string | null
) {
	return rpc<SpectateRoomResponse>('POST', `/api/rooms/${code}/spectate`, req, base, bearer);
}

/** Rooms where the signed-in account holds a seat (accounts mode only). */
export function myRooms(bearer: string, base?: string) {
	return rpc<MyRoom[]>('GET', '/api/me/rooms', undefined, base, bearer);
}

export function roomInfo(code: string, base?: string) {
	return rpc<RoomInfoResponse>('GET', `/api/rooms/${code}`, undefined, base);
}

export function meta(base?: string) {
	return rpc<MetaResponse>('GET', '/api/meta', undefined, base);
}

/** Replay bundle for a finished online game (404 while it's still live). */
export async function fetchReplayBundle(
	ref: string,
	base?: string,
	bearer?: string | null
): Promise<ReplayBundle> {
	const raw = await rpc<unknown>(
		'GET',
		`/api/replays/${encodeURIComponent(ref)}`,
		undefined,
		base,
		bearer
	);
	return parseReplayBundle(raw);
}

/** Convert an HTTP base URL to the WebSocket URL for a room. */
export function wsUrl(base: string, code: string, token: string): string {
	const wsBase = base.replace(/^http/, 'ws');
	return `${wsBase}/api/rooms/${code}/ws?token=${encodeURIComponent(token)}`;
}
