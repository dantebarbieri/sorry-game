<script lang="ts">
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import type { GameHistory } from '#lib/board/actions.ts';
	import { fetchReplayBundle } from '#lib/play/rest-client.ts';
	import { bundleSeatSides } from '#lib/play/replay-bundle.ts';
	import { gameToken } from '#lib/play/accounts.svelte.ts';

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
			const bundle = await fetchReplayBundle(replayRef, baseUrl ?? undefined, await gameToken());
			seatSides = bundleSeatSides(bundle);
			history = bundle.history;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			loading = false;
		}
	}
</script>

<button onclick={open} disabled={loading} title={error ?? 'Step through the finished game'}>
	{loading ? 'Loading replay…' : error ? 'Replay unavailable' : 'View replay'}
</button>

<a href={`/replay/${encodeURIComponent(replayRef)}`}>Replay link</a>

{#if history}
	<ReplayDrawer {history} {seatSides} onClose={() => (history = null)} />
{/if}
