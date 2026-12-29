// Gets a party player back into their room after the page was hidden, locked
// or offline for long enough that the server released the seat.

export interface PartySeatOptions {
	/** Whether the player is looking at the online game. */
	active: () => boolean;
	/** The server is reachable, so a refused connection isn't the network. */
	serverAnswers: () => Promise<boolean>;
	/** Check or reopen the connection now. */
	wake: () => void;
	onSeated: () => void;
	/** Called at most once. */
	onSeatLost: () => void;
}

export class PartySeatKeeper {
	#opts: PartySeatOptions;
	#lost = false;
	#checking = false;
	#disposed = false;

	constructor(opts: PartySeatOptions) {
		this.#opts = opts;
		document.addEventListener('visibilitychange', this.#onReturn);
		window.addEventListener('online', this.#onReturn);
	}

	seated() {
		this.#opts.onSeated();
	}

	/** Rejoining waits until the page is in use, so a background tab never
	 *  takes a seat. */
	seatLost() {
		this.#lost = true;
		if (this.#disposed || !this.#inUse()) return;
		this.dispose();
		this.#opts.onSeatLost();
	}

	async connectFailed() {
		if (this.#disposed || this.#checking || !this.#inUse()) return;
		this.#checking = true;
		const gone = await this.#opts.serverAnswers();
		this.#checking = false;
		if (gone) this.seatLost();
	}

	dispose() {
		this.#disposed = true;
		document.removeEventListener('visibilitychange', this.#onReturn);
		window.removeEventListener('online', this.#onReturn);
	}

	#inUse() {
		return document.visibilityState === 'visible' && this.#opts.active();
	}

	#onReturn = () => {
		if (!this.#inUse()) return;
		if (this.#lost) this.seatLost();
		else this.#opts.wake();
	};
}
