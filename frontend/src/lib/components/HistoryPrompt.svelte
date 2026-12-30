<script lang="ts">
	// Asks a connected full account whether games finished before anyone
	// signed in on this browser are theirs. Lives in the site header, so it's
	// on every page and never covers anything.
	import { answerUnclaimed, localHistory } from '#lib/play/local-history.svelte.ts';

	const count = $derived(localHistory.unclaimed.length);
</script>

<div class="history-prompt" class:open={count > 0} role="group" aria-label="Finished games">
	<!-- Always present, so screen readers announce the question. -->
	<span id="history-question" role="status">
		{#if count === 1}
			Add a finished game to your history?
		{:else if count > 1}
			Add {count} finished games to your history?
		{/if}
	</span>
	{#if count > 0}
		<span class="answers">
			<button class="add" aria-describedby="history-question" onclick={() => answerUnclaimed(true)}>
				Add
			</button>
			<button aria-describedby="history-question" onclick={() => answerUnclaimed(false)}>
				Don't add
			</button>
		</span>
	{/if}
</div>

<style>
	.history-prompt:not(.open) {
		position: absolute;
	}
	.open {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem 0.75rem;
		order: 3;
		flex-basis: 100%;
		font-size: 0.9rem;
	}
	.answers {
		display: flex;
		gap: 0.4rem;
	}
	button {
		background: transparent;
		color: inherit;
		border: 1px solid currentColor;
		border-radius: 6px;
		padding: 0.35rem 0.75rem;
		font: inherit;
		cursor: pointer;
	}
	button:hover {
		background: rgba(127, 127, 127, 0.15);
	}
	.add {
		background: rgba(246, 196, 84, 0.22);
		font-weight: 600;
	}
</style>
