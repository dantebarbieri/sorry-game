<script lang="ts">
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import type { GameHistory } from '#lib/board/actions.ts';
	import { fetchReplayBundle } from '#lib/play/rest-client.ts';
	import { gameToken } from '#lib/play/accounts.svelte.ts';

	interface Props {
		replayRef: string;
		baseUrl: string | null;
	}

	const { replayRef, baseUrl }: Props = $props();

	let history = $state<GameHistory | null>(null);
	let loading = $state(false);
	let error = $state<string | null>(null);

	async function open() {
		loading = true;
		error = null;
		try {
			const bundle = await fetchReplayBundle(replayRef, baseUrl ?? undefined, await gameToken());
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
	<ReplayDrawer {history} onClose={() => (history = null)} />
{/if}
