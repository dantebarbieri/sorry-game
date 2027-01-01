// Typed wrapper for the room WebSocket. Mirrors the
// `ClientMessage` / `ServerMessage` unions in
// `sorry-server/src/messages.rs` exactly — if the server changes shapes,
// TypeScript here is where it should fail first.

import type { GameStateView } from '#lib/board/state.ts';
import type { PlayerAction } from '#lib/board/actions.ts';

export interface LobbyPlayer {
	slot: number;
	name: string;
	player_type: PlayerSlotType;
	/** A bot is finishing this game for the person named here, who left. */
	taken_over?: boolean;
	connected: boolean;
	disconnect_secs?: number;
}

export type PlayerSlotType =
	| { kind: 'Human' }
	| { kind: 'Bot'; strategy: string }
	| { kind: 'Empty' };

export interface LobbySpectator {
	idx: number;
	name: string;
	connected: boolean;
	disconnect_secs?: number;
}

export interface RoomLobbyState {
	room_code: string;
	phase: string;
	players: LobbyPlayer[];
	spectators: LobbySpectator[];
	num_players: number;
	rules: string;
	creator: number;
	available_strategies: string[];
	available_rules: string[];
	idle_timeout_secs: number | null;
	turn_timer_secs: number | null;
	last_winners: number[];
	/** Ledger ref of the last finished game; see `fetchReplayBundle`. */
	last_replay_ref?: string;
	/** Seats that can open that replay, when only the accounts that played
	 *  may. Absent when anyone with the ref can. */
	last_replay_seats?: number[];
	/** How the current/last game reports to accounts. */
	ledger?: 'rated' | 'casual';
	/** Matchmaking room status; seats are reserved and host controls locked. */
	queue?: 'waiting' | 'starting' | 'playing';
}

/** The last game's replay ref, if the player in `seat` can open it. The server
 *  keeps no other copy to offer them. */
export function watchableReplay(lobby: RoomLobbyState | null, seat: number | null): string | null {
	if (!lobby?.last_replay_ref) return null;
	const seats = lobby.last_replay_seats;
	return !seats || (seat !== null && seats.includes(seat)) ? lobby.last_replay_ref : null;
}

/** Server-authoritative per-player view. Shape matches `PlayerView` in
 *  `sorry-core`; compatible with `GameStateView` for the renderer after
 *  `playerViewToGameState`. */
export interface PlayerView extends GameStateView {
	review?: import('./review.ts').Review;
	viewer: number;
	starting_player: number;
	/** `hands[p]` is non-null only for `p == viewer`. */
	hands: (string[] | null)[];
	rules_name: string;
	strategy_names: string[];
}

export type ClientMessage =
	| { type: 'ConfigureSlot'; slot: number; player_type: string }
	| { type: 'SetNumPlayers'; num_players: number }
	| { type: 'SetRules'; rules: string }
	| { type: 'KickPlayer'; slot: number }
	| { type: 'PromoteHost'; slot: number }
	| { type: 'SetTurnTimer'; secs: number | null }
	| { type: 'StartGame' }
	| { type: 'Action'; action: PlayerAction }
	| { type: 'PlayAgain' }
	| { type: 'ReturnToLobby' }
	| { type: 'TakeSlot'; slot: number }
	| { type: 'BecomeSpectator' }
	| { type: 'Hello'; token: string }
	| { type: 'Ping' };

export type ServerMessage =
	| { type: 'RoomState'; state: RoomLobbyState }
	| { type: 'GameState'; state: PlayerView; turn_deadline_secs?: number }
	| {
			type: 'ActionApplied';
			player: number;
			action: PlayerAction;
			state: PlayerView;
			turn_deadline_secs?: number;
	  }
	| {
			type: 'BotAction';
			player: number;
			action: PlayerAction;
			state: PlayerView;
			turn_deadline_secs?: number;
	  }
	| { type: 'TimeoutAction'; player: number; action: PlayerAction; state: PlayerView }
	| { type: 'PlayerJoined'; player_index: number; name: string }
	| { type: 'PlayerLeft'; player_index: number }
	| { type: 'PlayerReconnected'; player_index: number }
	| { type: 'Kicked'; reason: string }
	| { type: 'YourSeat'; player_index: number }
	| { type: 'Error'; code: string; message: string }
	/** Server is quiescing for an update; nothing was committed. Resend
	 *  the last action after `retry_after_ms`. */
	| { type: 'Paused'; retry_after_ms: number }
	| { type: 'Pong' };

export type WsStatus = 'connecting' | 'open' | 'closed' | 'error';

/** Server closes with 1012 when it restarts (e.g. a nightly update). The
 *  game is persisted and resumes in the new process, so reconnect promptly
 *  rather than backing off. */
export const CLOSE_SERVICE_RESTART = 1012;

/** Account-bound seat rejected the Hello (wrong account / bad token). */
export const CLOSE_POLICY = 1008;
/** Accounts session revoked (signed out elsewhere, banned, …). */
export const CLOSE_REVOKED = 4401;

/** Closes that reconnecting can't fix; the user has to sign in again. */
export function isAuthClose(code: number): boolean {
	return code === CLOSE_POLICY || code === CLOSE_REVOKED;
}

/** Delay before reconnect attempt number `attempt + 1`. */
export function reconnectDelayMs(closeCode: number, attempt: number): number {
	if (closeCode === CLOSE_SERVICE_RESTART) return 750 + Math.floor(Math.random() * 500);
	return Math.min(1000 * 2 ** Math.min(attempt + 1, 5), 30_000);
}

export interface WsClientOptions {
	url: string;
	onMessage: (msg: ServerMessage) => void;
	onStatusChange?: (status: WsStatus) => void;
	/** Ms between `Ping` frames. Set to 0 to disable. */
	heartbeatMs?: number;
	/** Accounts game token for an account's seat, sent as a `Hello` first
	 *  frame. Fetched before every (re)connect: the server only waits a few
	 *  seconds for it. */
	helloToken?: () => Promise<string>;
	/** There was no token. Return whether to keep trying. */
	onNoToken?: (error: unknown) => boolean;
	/** Socket closed for an auth reason ({@link isAuthClose}); no reconnect. */
	onAuthClose?: (code: number, reason: string) => void;
	/** A connection attempt closed before it opened: offline, or the server
	 *  no longer knows this session (browsers don't say which). */
	onConnectFailed?: () => void;
}

/** How long a socket has to answer after {@link RoomWsClient.wake}. */
export const WAKE_TIMEOUT_MS = 5000;

/** Thin WebSocket wrapper with exponential-backoff reconnect + heartbeat. */
export class RoomWsClient {
	#url: string;
	#sock: WebSocket | null = null;
	#onMessage: (msg: ServerMessage) => void;
	#onStatus: ((s: WsStatus) => void) | undefined;
	#heartbeatMs: number;
	#heartbeat: ReturnType<typeof setInterval> | null = null;
	#reconnectAttempt = 0;
	#disposed = false;
	#helloToken: WsClientOptions['helloToken'];
	#onNoToken: WsClientOptions['onNoToken'];
	#fetchingToken = false;
	#onAuthClose: WsClientOptions['onAuthClose'];
	#onConnectFailed: WsClientOptions['onConnectFailed'];
	#retry: ReturnType<typeof setTimeout> | null = null;
	#wakeCheck: ReturnType<typeof setTimeout> | null = null;

	constructor(opts: WsClientOptions) {
		this.#url = opts.url;
		this.#onMessage = opts.onMessage;
		this.#onStatus = opts.onStatusChange;
		this.#heartbeatMs = opts.heartbeatMs ?? 15_000;
		this.#helloToken = opts.helloToken;
		this.#onNoToken = opts.onNoToken;
		this.#onAuthClose = opts.onAuthClose;
		this.#onConnectFailed = opts.onConnectFailed;
	}

	connect() {
		if (this.#disposed || this.#fetchingToken) return;
		this.#retry = null;
		this.#onStatus?.('connecting');
		if (this.#helloToken) void this.#openWithToken(this.#helloToken);
		else this.#open();
	}

	async #openWithToken(helloToken: () => Promise<string>) {
		this.#fetchingToken = true;
		let token: string;
		try {
			token = await helloToken();
		} catch (e) {
			if (this.#disposed) return;
			this.#onStatus?.('closed');
			if (this.#onNoToken?.(e) ?? true) {
				const delay = reconnectDelayMs(0, this.#reconnectAttempt++);
				this.#retry = setTimeout(() => this.connect(), delay);
			} else {
				this.#disposed = true;
			}
			return;
		} finally {
			this.#fetchingToken = false;
		}
		if (!this.#disposed) this.#open(token);
	}

	#open(token?: string) {
		const sock = new WebSocket(this.#url);
		this.#sock = sock;
		let opened = false;
		sock.onopen = () => {
			opened = true;
			if (token) sock.send(JSON.stringify({ type: 'Hello', token } satisfies ClientMessage));
			this.#reconnectAttempt = 0;
			this.#onStatus?.('open');
			this.#startHeartbeat();
		};
		sock.onmessage = (ev) => {
			this.#clearWakeCheck();
			try {
				const msg = JSON.parse(ev.data as string) as ServerMessage;
				this.#onMessage(msg);
			} catch (e) {
				console.warn('[ws] malformed message', ev.data, e);
			}
		};
		sock.onerror = () => this.#onStatus?.('error');
		sock.onclose = (ev) => {
			this.#stopHeartbeat();
			this.#clearWakeCheck();
			this.#sock = null;
			this.#onStatus?.('closed');
			if (!this.#disposed && isAuthClose(ev.code)) {
				this.#disposed = true;
				this.#onAuthClose?.(ev.code, ev.reason);
			} else if (!this.#disposed) {
				const delay = reconnectDelayMs(ev.code, this.#reconnectAttempt);
				if (ev.code !== CLOSE_SERVICE_RESTART) this.#reconnectAttempt++;
				this.#retry = setTimeout(() => this.connect(), delay);
				if (!opened) this.#onConnectFailed?.();
			}
		};
	}

	/** The page is back in use: reconnect now rather than after the backoff,
	 *  and replace a socket that died or hung while the page was away. */
	wake() {
		if (this.#disposed) return;
		if (!this.#sock) {
			if (this.#retry) clearTimeout(this.#retry);
			this.#reconnectAttempt = 0;
			this.connect();
		} else if (!this.#wakeCheck) {
			const sock = this.#sock;
			if (sock.readyState === WebSocket.OPEN) this.send({ type: 'Ping' });
			this.#wakeCheck = setTimeout(() => {
				this.#wakeCheck = null;
				sock.onopen = sock.onmessage = sock.onerror = sock.onclose = null;
				sock.close();
				this.#stopHeartbeat();
				this.connect();
			}, WAKE_TIMEOUT_MS);
		}
	}

	send(msg: ClientMessage) {
		if (this.#sock && this.#sock.readyState === WebSocket.OPEN) {
			this.#sock.send(JSON.stringify(msg));
		} else {
			console.warn('[ws] send dropped, socket not open', msg);
		}
	}

	dispose() {
		this.#disposed = true;
		this.#stopHeartbeat();
		this.#clearWakeCheck();
		this.#sock?.close();
		this.#sock = null;
	}

	#clearWakeCheck() {
		if (this.#wakeCheck) clearTimeout(this.#wakeCheck);
		this.#wakeCheck = null;
	}

	#startHeartbeat() {
		this.#stopHeartbeat();
		if (this.#heartbeatMs <= 0) return;
		this.#heartbeat = setInterval(() => {
			this.send({ type: 'Ping' });
		}, this.#heartbeatMs);
	}
	#stopHeartbeat() {
		if (this.#heartbeat) {
			clearInterval(this.#heartbeat);
			this.#heartbeat = null;
		}
	}
}
