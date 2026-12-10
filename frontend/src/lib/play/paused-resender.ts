import type { ClientMessage } from './ws-client';

/** Messages the server may refuse with `Paused` during a deploy quiesce. */
export type CommitMessage = Extract<ClientMessage, { type: 'Action' } | { type: 'StartGame' }>;

/**
 * Remembers the last commit-type message (an action or game start) and,
 * when the server answers `Paused` (it is quiescing for an update), resends
 * it after `retry_after_ms` until it lands. Nothing was committed while
 * paused, so resending is always safe.
 */
export class PausedResender {
	#pending: CommitMessage | null = null;
	#timer: ReturnType<typeof setTimeout> | null = null;
	#send: (msg: CommitMessage) => void;
	#onUpdating: (updating: boolean) => void;

	constructor(send: (msg: CommitMessage) => void, onUpdating: (updating: boolean) => void) {
		this.#send = send;
		this.#onUpdating = onUpdating;
	}

	/** Send `msg`, remembering it in case the server is paused. */
	send(msg: CommitMessage) {
		this.#cancelTimer();
		this.#pending = msg;
		this.#send(msg);
	}

	/** The server refused the pending message; resend after the delay. */
	paused(retryAfterMs: number) {
		this.#onUpdating(true);
		if (!this.#pending) return;
		this.#cancelTimer();
		this.#timer = setTimeout(() => {
			this.#timer = null;
			if (this.#pending) this.#send(this.#pending);
		}, Math.max(100, retryAfterMs));
	}

	/** The game moved on (or the message was rejected outright): stop. */
	settled() {
		this.#cancelTimer();
		this.#pending = null;
		this.#onUpdating(false);
	}

	dispose() {
		this.#cancelTimer();
		this.#pending = null;
	}

	#cancelTimer() {
		if (this.#timer !== null) {
			clearTimeout(this.#timer);
			this.#timer = null;
		}
	}
}
