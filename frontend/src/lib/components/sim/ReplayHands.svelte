<script lang="ts">
	import { cardLabel } from '#lib/board/cards.ts';
	import type { ReplayState } from '#lib/board/replay.ts';
	import type { BoardSkin } from '#lib/board/skins.ts';
	import { PLAYER_NAMES } from '#lib/play/types.ts';

	interface Props {
		gameState: ReplayState;
		skin: BoardSkin;
	}

	const { gameState, skin }: Props = $props();

	/** Each hand, with the card just played put back in its place. */
	const rows = $derived(
		gameState.hands.map((hand, player) => {
			const side = gameState.seat_sides?.[player] ?? player;
			const cards = hand.map((card) => ({ label: cardLabel(card) ?? card, played: false }));
			const choice = gameState.last_choice;
			if (choice?.player === player) {
				cards.splice(choice.hand_index, 0, {
					label: cardLabel(choice.card) ?? choice.card,
					played: true
				});
			}
			return { name: PLAYER_NAMES[side], color: skin.palette.players[side], cards };
		})
	);
</script>

<section class="hands" aria-label="Hands">
	{#each rows as row, player (player)}
		<div class="row" style:--accent={row.color}>
			<span class="name">{row.name}</span>
			<ul>
				{#each row.cards as card, i (i)}
					<li class:played={card.played}>
						{card.label}{#if card.played}<span class="note">played</span>{/if}
					</li>
				{/each}
			</ul>
		</div>
	{/each}
</section>

<style>
	.hands {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(24rem, 100%), 1fr));
		gap: 0.4rem 1rem;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}
	.name {
		flex: 0 0 3.4rem;
		font-size: 0.8rem;
		font-weight: 600;
	}
	ul {
		display: flex;
		flex-wrap: wrap;
		gap: 0.25rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 0.3rem;
		min-width: 1.9rem;
		height: 1.7rem;
		padding: 0 0.3rem;
		box-sizing: border-box;
		border: 2px solid var(--accent);
		border-radius: 5px;
		background: #fbf6e7;
		color: #1b1710;
		font-size: 0.85rem;
		font-weight: 700;
	}
	li.played {
		background: #1b1710;
		color: #fbf6e7;
	}
	.note {
		font-size: 0.68rem;
		font-weight: 600;
	}
	/* Fit six cards on one line on small phones. */
	@media (max-width: 380px) {
		.name {
			flex-basis: 2.7rem;
		}
		li {
			min-width: 1.7rem;
			padding: 0 0.15rem;
		}
		.note {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
		}
	}
</style>
