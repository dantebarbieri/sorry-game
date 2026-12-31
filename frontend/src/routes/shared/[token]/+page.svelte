<script lang="ts">
	// A finished game someone made public (`/sorry/shared/{token}`). Needs no
	// account and asks for none; the root layout leaves the account header out.
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { hideFromSearch } from '@danteb/accounts-client/replay-share';
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import ReplaySeats from '#lib/components/sim/ReplaySeats.svelte';
	import { replaySeatSides } from '#lib/play/replay-bundle.ts';
	import { loadSharedReplay, sharedReplayUrl, type SharedLoad } from '#lib/play/replay-loader.ts';

	const token = $derived(page.params.token ?? '');
	let result = $state.raw<SharedLoad | null>(null);

	async function load(of: string) {
		result = null;
		const loaded = await loadSharedReplay(of);
		if (of === token) result = loaded;
	}

	onMount(hideFromSearch);
	$effect(() => {
		void load(token);
	});
</script>

<svelte:head><title>Shared replay · Sorry!</title></svelte:head>

{#snippet data()}
	<a href={sharedReplayUrl(token)} rel="nofollow">this game as data (JSON)</a>
{/snippet}

<section class="shared">
	{#if result?.kind === 'ok'}
		{@const replay = result.replay}
		<h1>A game shared by {replay.seats[replay.shared_by].display_name}</h1>
		<p>
			Press play to watch it, or step through one move at a time. Every card is open. Names of other
			people are hidden.
		</p>
		<ReplayDrawer history={replay.history} seatSides={replaySeatSides(replay.seats)}>
			{#snippet players()}
				<ReplaySeats seats={replay.seats} history={replay.history} />
			{/snippet}
		</ReplayDrawer>
		<p class="hint">For programs: {@render data()}.</p>
	{:else if !result}
		<h1>Shared replay</h1>
		<p role="status">Loading…</p>
	{:else}
		{#if result.kind === 'stopped'}
			<h1>This link does not work any more</h1>
			<p role="alert">
				The person who shared this replay may have stopped sharing it, or part of the link is
				missing. Ask them for a new link.
			</p>
		{:else if result.kind === 'unsupported'}
			<h1>This replay cannot be played here</h1>
			<p role="alert">
				This replay was recorded by another version of the game. The link itself is fine.
				{#if result.data}You can still open {@render data()}.{/if}
			</p>
		{:else}
			<h1>Shared replay</h1>
			<p role="alert">{result.message}</p>
		{/if}
		<div class="actions">
			{#if result.kind === 'error'}
				<button type="button" onclick={() => load(token)}>Try again</button>
			{/if}
			<a class="button" href={resolve('/')}>See the game</a>
		</div>
	{/if}
</section>

<style>
	.shared {
		box-sizing: border-box;
		width: 100%;
		max-width: 62rem;
		margin: 0 auto;
		padding: 1rem;
	}
	h1 {
		margin: 0;
		font-size: 1.5rem;
		line-height: 1.25;
		overflow-wrap: anywhere;
	}
	p {
		max-width: 60ch;
		margin: 0.5rem 0 1rem;
		line-height: 1.5;
	}
	a {
		color: inherit;
	}
	.hint {
		font-size: 0.9rem;
	}
	.hint a {
		display: inline-block;
		padding: 0.75rem 0;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
	}
	.actions > * {
		display: inline-flex;
		align-items: center;
		min-height: 44px;
		padding: 0.35rem 1rem;
		border: 1px solid currentColor;
		border-radius: 6px;
		background: transparent;
		color: inherit;
		font: inherit;
		text-decoration: none;
		cursor: pointer;
	}
</style>
