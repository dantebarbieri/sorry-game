// See https://kit.svelte.dev/docs/types#app
declare global {
	namespace App {
		// interface Error {}
		// interface Locals {}
		// interface PageData {}
		interface PageState {
			/** Sent back to a party link by its room: `rejoin` after losing the
			 *  seat (`watch` for spectators), `failed` if that didn't help. */
			party?: 'rejoin' | 'watch' | 'failed';
		}
		// interface Platform {}
	}
}

export {};
