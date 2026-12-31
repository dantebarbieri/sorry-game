<script lang="ts">
	// Who played, for the pages that show a stored replay.
	import type { GameHistory } from '#lib/board/actions.ts';
	import BotBadge from '#lib/components/play/BotBadge.svelte';
	import { seatTakenOver, type PublicSeat } from '#lib/play/replay-bundle.ts';

	interface Props {
		seats: PublicSeat[];
		history: GameHistory;
	}

	const { seats, history }: Props = $props();
</script>

<ul class="seats">
	{#each seats as seat (seat.seat)}
		<li>
			{seat.symbol}: {seat.display_name}
			{#if seat.bot_strategy}
				<BotBadge
					name={seat.display_name}
					strategy={seat.bot_strategy}
					takenOver={seatTakenOver(history, seat)}
				/>
			{/if}
		</li>
	{/each}
</ul>

<style>
	.seats {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		align-items: center;
		gap: 0.25rem 1rem;
		flex-wrap: wrap;
	}
	li {
		min-width: 0;
		overflow-wrap: anywhere;
	}
</style>
