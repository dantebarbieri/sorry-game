<script lang="ts">
	// Replay deep link (`/sorry/replay/{local_ref}`), linked from the
	// accounts history page.
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import ShareReplay from '#lib/components/play/ShareReplay.svelte';
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import ReplaySeats from '#lib/components/sim/ReplaySeats.svelte';
	import { accounts, accountsAnswered, gameToken, probeAccounts } from '#lib/play/accounts.svelte.ts';
	import { DEFAULT_SERVER_URL } from '#lib/play/rest-client.ts';
	import { replaySeatSides } from '#lib/play/replay-bundle.ts';
	import { loadReplay, type ReplayLoad } from '#lib/play/replay-loader.ts';

	const ref = $derived(page.params.id ?? '');
	let result = $state<ReplayLoad | null>(null);
	let signedIn = $state(false);

	async function load(id: string) {
		result = null;
		if (!accounts.client) await probeAccounts(DEFAULT_SERVER_URL);
		await accountsAnswered();
		const token = await gameToken(DEFAULT_SERVER_URL);
		result = await loadReplay(id, { token, accountsEnabled: accounts.client !== null });
	}

	$effect(() => {
		void load(ref);
	});

	// Retry once the player signs in through the header widget.
	$effect(() => {
		const c = accounts.client;
		if (!c) return;
		signedIn = c.getState().account !== null;
		return c.subscribe(() => {
			const now = c.getState().account !== null;
			if (now && !signedIn && result?.kind === 'sign-in') void load(ref);
			signedIn = now;
		});
	});

	function download(raw: unknown) {
		const blob = new Blob([JSON.stringify(raw, null, 2)], { type: 'application/json' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = `sorry-replay-${ref}.json`;
		a.click();
		URL.revokeObjectURL(url);
	}
</script>

<svelte:head><title>Replay · Sorry!</title></svelte:head>

<section class="replay-page">
	{#if !result}
		<p>Loading replay…</p>
	{:else if result.kind === 'ok'}
		{@const bundle = result.bundle}
		<ReplayDrawer
			history={bundle.history}
			privateGame={{ ref, seats: bundle.header.seats }}
			seatSides={replaySeatSides(bundle.header.seats)}
			onClose={() => goto(resolve('/play'))}
		>
			{#snippet players()}
				<ReplaySeats seats={bundle.header.seats} history={bundle.history} />
				<div><ShareReplay replayRef={ref} /></div>
			{/snippet}
		</ReplayDrawer>
	{:else if result.kind === 'sign-in'}
		<p>This replay isn't open to everyone.</p>
		<p class="hint">
			If you were signed in when you played this game, sign in at the top of the page to watch it.
		</p>
	{:else if result.kind === 'unsupported'}
		{@const raw = result.raw}
		<p>This replay was recorded by an older version and can't be played here.</p>
		<button onclick={() => download(raw)}>Download replay JSON</button>
	{:else if result.kind === 'unavailable'}
		<p>Replay unavailable.</p>
	{:else}
		<p>Could not load the replay: {result.message}</p>
		<button onclick={() => load(ref)}>Retry</button>
	{/if}
</section>

<style>
	.replay-page {
		padding: 1.5rem;
	}
	.hint {
		opacity: 0.7;
	}
</style>
