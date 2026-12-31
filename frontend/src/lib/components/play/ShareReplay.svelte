<script lang="ts">
	// "Share replay": turns a finished online game into a link anyone can open.
	// Renders nothing for people who can't share it. The dialog is the one every
	// game uses; its colors are the `--share-*` in the root layout.
	import { replayLink, type ReplayLink } from '@danteb/accounts-client/replay-share';
	import { accounts } from '#lib/play/accounts.svelte.ts';

	interface Props {
		replayRef: string;
	}

	const { replayRef }: Props = $props();

	/** How long to wait before asking again whether the game can be shared. */
	const RETRY_MS = 10_000;

	type Dialog = typeof import('@danteb/accounts-client/share-dialog');

	/** `null`: not shared yet. `undefined`: can't be, or not known. */
	let link = $state<ReplayLink | undefined>();
	let dialog = $state.raw<Dialog | null>(null);
	let open = $state(false);
	let button = $state<HTMLButtonElement | null>(null);

	$effect(() => {
		const client = accounts.client;
		const localRef = replayRef;
		link = undefined;
		if (!client) return;
		let account: string | undefined;
		let timer: ReturnType<typeof setTimeout> | undefined;
		async function check(id: string) {
			try {
				const token = await client!.getToken('game');
				const found = await replayLink({ game: 'sorry', localRef, token });
				// Loaded before the button shows, so that a tap opens it at once.
				if (found !== undefined) dialog ??= await import('@danteb/accounts-client/share-dialog');
				if (id === account) link = found;
			} catch {
				// Without an answer there is no telling whether the button would work.
				if (id === account) timer = setTimeout(() => void check(id), RETRY_MS);
			}
		}
		const update = () => {
			const id = client.getState().account?.id;
			if (id === account) return;
			account = id;
			clearTimeout(timer);
			link = undefined;
			if (id) void check(id);
		};
		const unsubscribe = client.subscribe(update);
		update();
		return () => {
			account = undefined;
			clearTimeout(timer);
			unsubscribe();
		};
	});

	async function share() {
		const client = accounts.client;
		if (!client || !dialog) return;
		open = true;
		await dialog.openShareDialog({
			game: 'sorry',
			localRef: replayRef,
			title: 'Sorry! replay',
			opener: button,
			getToken: (force) => client.getToken('game', force),
			guest: client.getState().account?.kind === 'guest',
			link,
			onChange: (now) => (link = now)
		});
		open = false;
	}
</script>

<!-- It stays while the dialog explains why sharing stopped working. -->
{#if link !== undefined || open}
	<button bind:this={button} type="button" class="share-replay" onclick={share}>Share replay</button>
{/if}

<style>
	.share-replay {
		min-height: 44px;
		padding: 0.35rem 0.9rem;
		border: 1px solid currentColor;
		border-radius: 6px;
		background: rgba(246, 196, 84, 0.22);
		color: inherit;
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.share-replay:hover {
		background: rgba(246, 196, 84, 0.35);
	}
</style>
