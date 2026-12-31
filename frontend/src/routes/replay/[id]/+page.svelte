<script lang="ts">
	// Replay deep link (`{origin}/replay/{local_ref}`), linked from the
	// accounts history page.
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import BotBadge from '#lib/components/play/BotBadge.svelte';
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import { accounts, gameToken, probeAccounts } from '#lib/play/accounts.svelte.ts';
	import { DEFAULT_SERVER_URL } from '#lib/play/rest-client.ts';
	import { bundleSeatSides, seatTakenOver } from '#lib/play/replay-bundle.ts';
	import { loadReplay, type ReplayLoad } from '#lib/play/replay-loader.ts';

	const ref = $derived(page.params.id ?? '');
	let result = $state<ReplayLoad | null>(null);
	let signedIn = $state(false);

	async function load(id: string) {
		result = null;
		if (!accounts.client) await probeAccounts(DEFAULT_SERVER_URL);
		const token = await gameToken();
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
			history={result.bundle.history}
			seatSides={bundleSeatSides(result.bundle)}
			onClose={() => goto('/play')}
		>
			{#snippet players()}
				<ul class="seats">
					{#each bundle.header.seats as seat (seat.seat)}
						<li>
							{seat.symbol}: {seat.display_name}
							{#if seat.bot_strategy}
								<BotBadge
									name={seat.display_name}
									strategy={seat.bot_strategy}
									takenOver={seatTakenOver(bundle, seat)}
								/>
							{/if}
						</li>
					{/each}
				</ul>
			{/snippet}
		</ReplayDrawer>
	{:else if result.kind === 'sign-in'}
		<p>Sign in to view this replay.</p>
		<p class="hint">Use the account menu above, then this page reloads the replay.</p>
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
	.seats {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		align-items: center;
		gap: 0.25rem 1rem;
		flex-wrap: wrap;
	}
	.hint {
		opacity: 0.7;
	}
</style>
