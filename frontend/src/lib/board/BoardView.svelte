<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import Board2D from './Board2D.svelte';
	import type BoardCanvas from './BoardCanvas.svelte';
	import { boardView } from './view-mode.svelte';

	const props: Omit<ComponentProps<typeof BoardCanvas>, 'onUnavailable'> = $props();

	// Set when this browser can't show the 3D board, so we stay on 2D.
	let unavailable = $state(false);
</script>

{#if boardView.mode === '2d' || unavailable}
	<Board2D {...props} />
	{#if boardView.mode === '3d'}
		<p class="note" role="status">3D isn't available in this browser, so the board is in 2D.</p>
	{/if}
{:else}
	<!-- Loaded on demand so 2D players never download three.js. -->
	{#await import('./BoardCanvas.svelte')}
		<p class="note">Loading 3D board…</p>
	{:then { default: Canvas }}
		<Canvas {...props} onUnavailable={() => (unavailable = true)} />
	{:catch}
		<Board2D {...props} />
	{/await}
{/if}

<style>
	.note {
		position: absolute;
		bottom: 0.5rem;
		left: 0;
		right: 0;
		margin: 0;
		text-align: center;
		font-size: 0.85rem;
		opacity: 0.8;
		pointer-events: none;
	}
</style>
