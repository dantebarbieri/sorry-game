<script lang="ts">
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import ShareReplay from './ShareReplay.svelte';
	import type { GameHistory } from '#lib/board/actions.ts';
	import { replayPath } from '#lib/links.ts';
	import { DEFAULT_SERVER_URL, fetchReplayBundle } from '#lib/play/rest-client.ts';
	import { replaySeatSides } from '#lib/play/replay-bundle.ts';
	import type { PrivateGame } from '#lib/play/review.ts';
	let privateGame = $state.raw<PrivateGame>();
	import { gameToken, isOwnServer } from '#lib/play/accounts.svelte.ts';

	interface Props {
		replayRef: string;
		baseUrl: string | null;
	}

	const { replayRef, baseUrl }: Props = $props();

	let history = $state<GameHistory | null>(null);
	let seatSides = $state<number[] | undefined>(undefined);
	let loading = $state(false);
	let error = $state<string | null>(null);

	async function open() {
		loading = true;
		error = null;
		try {
			const base = baseUrl ?? DEFAULT_SERVER_URL;
			const bundle = await fetchReplayBundle(replayRef, base, await gameToken(base));
			seatSides = replaySeatSides(bundle.header.seats);
			privateGame = isOwnServer(base) ? { ref: replayRef, seats: bundle.header.seats } : undefined;
			history = bundle.history;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			loading = false;
		}
	}
</script>

<button onclick={open} disabled={loading} title={error ?? 'Step through the finished game'}>
	{loading ? 'Loading replay…' : error ? 'Replay unavailable' : 'View replay & review'}
</button>

<a href={replayPath(replayRef)}>Replay link</a>

{#if !baseUrl || isOwnServer(baseUrl)}
	<ShareReplay {replayRef} />
{/if}

{#if history}
	<ReplayDrawer {history} {seatSides} {privateGame} onClose={() => (history = null)} />
{/if}
