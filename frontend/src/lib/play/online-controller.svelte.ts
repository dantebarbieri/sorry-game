import type { BoardGeometry } from '#lib/board/geometry.ts';
import { isGameOver, type GameStateView } from '#lib/board/state.ts';
import type { StepCommand } from '#lib/board/BoardCanvas.svelte';
import type { Move, PlayerAction } from '#lib/board/actions.ts';
import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';
import type { PlayController, PlaySetup } from './types';
import { DEFAULT_SETUP } from './types';
import {
	CLOSE_REVOKED,
	RoomWsClient,
	watchableReplay,
	type PlayerView,
	type RoomLobbyState,
	type ServerMessage
} from './ws-client';
import { ApiError, partyInfo, wsUrl } from './rest-client';
import { isSignedOut, returnToken } from './accounts.svelte';
import { PausedResender } from './paused-resender';
import { PartySeatKeeper } from './party-seat';
import { saveSeat, seatedSession, type Session } from './session';

const ROLE_CHANGED = 'role_changed';

/** `Kicked` reason when a seat is released, not taken away by the host. */
const KICKED_FOR_ABSENCE = 'Disconnected for too long';

const SIGNED_OUT =
	"You're signed out. Sign in at the top of the page to return to your seat; it's kept for your account.";
const UNCONFIRMED = "Your account couldn't be confirmed. Your seat is kept for it. Trying again…";

/** The game server is up, so a refused connection means the seat is gone. */
async function serverAnswers(baseUrl: string, partyId: string): Promise<boolean> {
	try {
		await partyInfo(partyId, baseUrl);
		return true;
	} catch (e) {
		return e instanceof ApiError && e.status === 404;
	}
}

function playerViewToGameState(pv: PlayerView): GameStateView {
	return {
		num_players: pv.num_players,
		pawn_positions: pv.pawn_positions,
		current_player: pv.current_player,
		turn_count: pv.turn_count,
		drawn_card: pv.drawn_card ?? null,
		deck_remaining: pv.deck_remaining,
		discard: pv.discard,
		winners: pv.winners,
		truncated: pv.truncated,
		current_turn: null,
		action_needed: pv.action_needed,
		seat_sides: pv.seat_sides,
		hands: pv.hands
	};
}

export interface PartyOptions {
	party: NonNullable<Session['party']>;
	/** Whether the player is looking at the online game. */
	active: () => boolean;
	/** The room answered; the seat is good. */
	onSeated: () => void;
	/** The seat is gone: go back through the party link. */
	onSeatLost: () => void;
}

export type OnlineRole = 'player' | 'spectator';

export class OnlineController implements PlayController {
	review = $state.raw<PlayerView['review']>();
	#ws: RoomWsClient | null = null;
	#geometry = $state<BoardGeometry | null>(null);
	#gameState = $state<GameStateView | null>(null);
	#error = $state<string | null>(null);
	#lobby = $state<RoomLobbyState | null>(null);
	#status = $state<'idle' | 'connecting' | 'connected' | 'closed'>('idle');
	#viewer = $state<number | null>(null);
	#role = $state<OnlineRole>('player');
	#setup = $state<PlaySetup>(DEFAULT_SETUP);
	#baseUrl: string | null = null;
	#updating = $state(false);
	#signInNeeded = $state(false);
	#roomCode = $state<string | null>(null);
	#seat: { session: Session; party?: PartyOptions } | null = null;
	/** A card and its move are on their way to the server. */
	#playingCard = $state(false);
	/** The move to send once the server has accepted its card. */
	#queuedMove: Move | null = null;
	#party: PartySeatKeeper | null = null;
	#resender = new PausedResender(
		(msg) => this.#ws?.send(msg),
		(updating) => (this.#updating = updating)
	);

	/** True while the server is pausing for an update; the last action is
	 *  resent automatically once it resumes. */
	get updating() {
		return this.#updating;
	}

	/** The seat belongs to an account that isn't signed in here. */
	get signInNeeded() {
		return this.#signInNeeded;
	}

	/** The room this player is in, or is returning to. */
	get roomCode() {
		return this.#roomCode;
	}

	/** HTTP base of the connected server (for REST calls like replays). */
	get baseUrl() {
		return this.#baseUrl;
	}

	get geometry() {
		return this.#geometry;
	}
	get gameState() {
		return this.#gameState;
	}
	get lastStep(): StepCommand | undefined {
		return undefined;
	}
	get error() {
		return this.#error;
	}
	get stepping() {
		return this.#playingCard;
	}
	get gameOver() {
		return this.#gameState !== null && isGameOver(this.#gameState);
	}
	get setup() {
		return this.#setup;
	}
	get lobby() {
		return this.#lobby;
	}
	get status() {
		return this.#status;
	}
	get viewer() {
		return this.#viewer;
	}
	get role() {
		return this.#role;
	}
	/** Ref of the last game's replay, if this player can open it. */
	get replayRef() {
		return watchableReplay(this.#lobby, this.#viewer);
	}
	get spectators() {
		return this.#lobby?.spectators ?? [];
	}

	/** Try the same seat again, after signing in. */
	async reconnect() {
		if (this.#seat) await this.connect(this.#seat.session, this.#seat.party);
	}

	async connect(session: Session, party?: PartyOptions) {
		const { baseUrl, code, token, role } = session;
		this.#ws?.dispose();
		this.#seat = { session, party };
		this.#roomCode = code;
		this.#signInNeeded = false;
		this.#role = role;
		this.#baseUrl = baseUrl;
		this.#viewer = role === 'spectator' ? null : session.index;
		this.#status = 'connecting';
		this.#error = null;
		// Load board geometry once — rules name comes from the server's
		// lobby state on first `RoomState` message. The geometry is the
		// same for every current variant, so load Standard here and
		// trust that no variant with a different topology is active.
		try {
			const wasm = await loadWasm();
			this.#geometry = parseJsonOrThrow<BoardGeometry>(wasm.get_board_geometry('Standard'));
		} catch (e) {
			this.#error = e instanceof Error ? e.message : String(e);
			this.#status = 'closed';
			return;
		}

		this.#party?.dispose();
		this.#party = party
			? new PartySeatKeeper({
					active: party.active,
					serverAnswers: () => serverAnswers(baseUrl, party.party.id),
					wake: () => this.#ws?.wake(),
					onSeated: party.onSeated,
					onSeatLost: party.onSeatLost
				})
			: null;
		this.#ws = new RoomWsClient({
			url: wsUrl(baseUrl, code, token),
			onMessage: (msg) => this.#onMessage(msg),
			onStatusChange: (s) => {
				if (s === 'open') {
					this.#status = 'connected';
					if (this.#error === UNCONFIRMED) this.#error = null;
				}
				else if (s === 'closed' || s === 'error') this.#status = 'closed';
			},
			helloToken:
				role === 'player' && session.account ? () => returnToken(baseUrl) : undefined,
			onNoToken: (e) => {
				const signedOut = isSignedOut(e);
				this.#error = signedOut ? SIGNED_OUT : UNCONFIRMED;
				if (signedOut) {
					this.#signInNeeded = true;
					this.#party?.seatLost();
				}
				return !signedOut;
			},
			onAuthClose: (closeCode, reason) => {
				this.#error =
					closeCode === CLOSE_REVOKED
						? 'Your accounts session ended. Sign in again to return to your seat.'
						: reason.includes('another account')
							? 'This seat belongs to a different account. Sign in with that account to return to it.'
							: "Your account couldn't be confirmed. Sign in again to return to your seat.";
				this.#status = 'closed';
				this.#signInNeeded = true;
				this.#party?.seatLost();
			},
			onConnectFailed: () => void this.#party?.connectFailed()
		});
		this.#ws.connect();
	}

	disconnect() {
		this.#party?.dispose();
		this.#party = null;
		this.#resender.dispose();
		this.#ws?.dispose();
		this.#ws = null;
		this.#seat = null;
		this.#roomCode = null;
		this.#signInNeeded = false;
		this.#status = 'closed';
	}

	#onMessage(msg: ServerMessage) {
		switch (msg.type) {
			case 'RoomState':
				this.#party?.seated();
				this.#lobby = msg.state;
				// Derive the play setup so it matches what the server is using.
				this.#setup = {
					rules: (msg.state.rules as PlaySetup['rules']) ?? 'Standard',
					seats: msg.state.players.map((p) => {
						if (p.player_type.kind === 'Human') return { type: 'Human' as const };
						if (p.player_type.kind === 'Bot')
							return {
								type: 'Bot' as const,
								strategy: p.player_type.strategy,
								name: p.name,
								takenOver: p.taken_over
							};
						return { type: 'Empty' as const };
					})
				};
				break;
			case 'GameState':
			case 'ActionApplied':
			case 'BotAction':
			case 'TimeoutAction':
				this.#party?.seated();
				this.#resender.settled();
				this.#gameState = playerViewToGameState(msg.state);
				this.review = msg.state.review;
				// The server doesn't resend the lobby when a game starts.
				if (this.#lobby?.phase === 'lobby') {
					this.#lobby = { ...this.#lobby, phase: 'in_game' };
				}
				this.#sendQueuedMove();
				break;
			case 'YourSeat':
				// The server is the only authority on our seat; host status
				// follows from it, never from the seat we asked for.
				this.#role = 'player';
				this.#viewer = msg.player_index;
				if (this.#seat) {
					this.#seat.session = seatedSession(this.#seat.session, msg.player_index);
					saveSeat(this.#seat.session.token, msg.player_index);
				}
				break;
			case 'Paused':
				this.#resender.paused(msg.retry_after_ms);
				break;
			case 'Error':
				if (msg.code === ROLE_CHANGED && this.#seat) {
					// A spectator took a seat; the same token now opens it.
					const session: Session = { ...this.#seat.session, role: 'player' };
					saveSeat(session.token, session.index);
					void this.connect(session, this.#seat.party);
					break;
				}
				this.#resender.settled();
				this.#queuedMove = null;
				this.#playingCard = false;
				this.#error = `${msg.code}: ${msg.message}`;
				break;
			case 'Kicked':
				if (this.#party && msg.reason === KICKED_FOR_ABSENCE) {
					this.#ws?.dispose();
					this.#party.seatLost();
					break;
				}
				this.#error = `Kicked: ${msg.reason}`;
				this.disconnect();
				break;
			// Lobby-only events are ignored here; the OnlineLobby component
			// re-reads `#lobby` on every `RoomState`.
		}
	}

	// ─── PlayController (interactive surface) ────────────────────────────

	async commitAction(action: PlayerAction) {
		this.#resender.send({ type: 'Action', action });
	}

	async playCard(handIndex: number, mv: Move) {
		if (this.#playingCard) return;
		this.#playingCard = true;
		this.#queuedMove = mv;
		await this.commitAction({ type: 'ChooseCard', hand_index: handIndex });
	}

	/** One message at a time, so a paused server can't lose the card. */
	#sendQueuedMove() {
		const mv = this.#queuedMove;
		const an = this.#gameState?.action_needed;
		this.#queuedMove = null;
		if (mv && an?.type === 'ChooseMove' && an.player === this.#viewer) {
			void this.commitAction({ type: 'PlayMove', mv });
		} else {
			this.#playingCard = false;
		}
	}

	isLocalHuman() {
		return false;
	}

	async stepBot() {
		// No-op: the server plays bots server-side.
	}

	async newGame() {
		// Online "new game" = PlayAgain after a game ends (or ReturnToLobby).
		this.#ws?.send({ type: 'PlayAgain' });
	}

	async passFor(seat: number) {
		const an = this.#gameState?.action_needed;
		if (an?.type !== 'ChooseMove') return;
		if (an.player !== seat) return;
		const pass = an.legal_moves.find((m) => m.type === 'Pass');
		if (!pass) return;
		await this.commitAction({ type: 'PlayMove', mv: pass });
	}

	// ─── Lobby controls ──────────────────────────────────────────────────

	/** `playerType` is `Empty` (an open seat) or `Bot:<strategy>`. */
	configureSlot(slot: number, playerType: string) {
		this.#ws?.send({ type: 'ConfigureSlot', slot, player_type: playerType });
	}
	setNumPlayers(n: number) {
		this.#ws?.send({ type: 'SetNumPlayers', num_players: n });
	}
	setRules(rules: string) {
		this.#ws?.send({ type: 'SetRules', rules });
	}
	kickPlayer(slot: number) {
		this.#ws?.send({ type: 'KickPlayer', slot });
	}
	promoteHost(slot: number) {
		this.#ws?.send({ type: 'PromoteHost', slot });
	}
	setTurnTimer(secs: number | null) {
		this.#ws?.send({ type: 'SetTurnTimer', secs });
	}
	startGame() {
		this.#resender.send({ type: 'StartGame' });
	}
	returnToLobby() {
		this.#ws?.send({ type: 'ReturnToLobby' });
	}
	takeSlot(slot: number) {
		this.#ws?.send({ type: 'TakeSlot', slot });
	}
	becomeSpectator() {
		this.#ws?.send({ type: 'BecomeSpectator' });
		// The server updates our session to a spectator role; from this
		// point on the same socket is filtered as a spectator. Locally we
		// flip our view state so the UI hides "my" seat affordances.
		this.#role = 'spectator';
		this.#viewer = null;
	}
}
