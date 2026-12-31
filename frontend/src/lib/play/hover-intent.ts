type Pointer = Pick<PointerEvent, 'pointerType' | 'movementX' | 'movementY'>;

/** Decides when a mouse over the bot badge means to open its bubble. */
export class HoverIntent {
	/** Closed under the mouse, which has to leave before it opens the bubble again. */
	#quiet = false;

	entered() {
		this.#quiet = false;
	}

	closed() {
		this.#quiet = true;
	}

	/** Browsers also send pointer events when the page scrolls or changes under a still mouse. */
	opens({ pointerType, movementX, movementY }: Pointer): boolean {
		return pointerType === 'mouse' && !this.#quiet && (movementX !== 0 || movementY !== 0);
	}
}
