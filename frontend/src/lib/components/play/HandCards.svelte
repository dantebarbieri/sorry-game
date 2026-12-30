<script lang="ts">
	import { cardLabel } from '#lib/board/cards.ts';
	import type { BoardSkin } from '#lib/board/skins.ts';
	import { isGameOver, type GameStateView } from '#lib/board/state.ts';
	import { PLAYER_NAMES, type ViewerSeat } from '#lib/play/types.ts';

	interface Props {
		skin: BoardSkin;
		gameState: GameStateView | null;
		viewer: ViewerSeat;
		busy: boolean;
		/** The card picked but not yet played. */
		picked: number | null;
		/** Ask before playing the picked card, because it can't move. */
		confirmPlay: boolean;
		/** Cards that reach the tapped space, when the player must say which. */
		choices: number[] | null;
		/** Keep the cards face down until this player says they're ready. */
		covered: boolean;
		/** Take up space beside the board instead of floating over it. */
		docked?: boolean;
		onReveal: () => void;
		onChoose: (handIndex: number) => void;
		onConfirm: () => void;
	}

	const {
		skin,
		gameState,
		viewer,
		busy,
		picked,
		confirmPlay,
		choices,
		covered,
		docked = false,
		onReveal,
		onChoose,
		onConfirm
	}: Props = $props();

	const side = $derived(viewer === null ? 0 : (gameState?.seat_sides?.[viewer] ?? viewer));
	const over = $derived(
		(!!gameState && isGameOver(gameState)) ||
			(viewer !== null && !!gameState?.winners.includes(viewer))
	);
	const hand = $derived(viewer === null || over ? [] : (gameState?.hands?.[viewer] ?? []));

	/** Which cards can move a pawn, while it's this player's turn to pick. */
	const playable = $derived.by(() => {
		const an = gameState?.action_needed;
		return an?.type === 'ChooseCard' && an.player === viewer ? an.playable_card_indices : null;
	});
</script>

{#if hand.length > 0}
	<div
		class="hand"
		class:docked
		role="group"
		aria-label="Your hand"
		style:--accent={skin.palette.players[side]}
	>
		{#if covered}
			<button type="button" class="reveal" onclick={onReveal}>
				Show {PLAYER_NAMES[side]}'s cards
			</button>
		{:else}
			{#each hand as card, i (i)}
				{@const label = cardLabel(card) ?? card}
				{@const stuck = playable !== null && !playable.includes(i)}
				<button
					type="button"
					class="card"
					class:stuck
					class:picked={picked === i}
					class:choice={choices?.includes(i)}
					class:faded={choices && !choices.includes(i)}
					aria-pressed={picked === i}
					class:sorry={label === 'Sorry!'}
					disabled={playable === null || busy}
					aria-label="Play {label}{stuck ? ' (no move)' : ''}"
					title={stuck ? "This card can't move anything" : undefined}
					onclick={() => onChoose(i)}
				>
					<span class="value">{label}</span>
					{#if stuck}<span class="note">no move</span>{/if}
				</button>
			{/each}
			{#if confirmPlay && picked !== null}
				<button type="button" class="confirm" disabled={busy} onclick={onConfirm}>
					Play {cardLabel(hand[picked])} without moving
				</button>
			{/if}
		{/if}
	</div>
{/if}

<style>
	.hand {
		position: absolute;
		bottom: 0.65rem;
		left: 50%;
		transform: translateX(-50%);
		z-index: 3;
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		gap: 0.4rem;
	}
	/* Beside the 3D board, under the turn card, when there's room. */
	@media (min-width: 60rem) {
		.hand {
			top: 7.5rem;
			bottom: auto;
			left: 0.75rem;
			transform: none;
			width: 11rem;
			justify-content: flex-start;
		}
	}
	.hand.docked {
		position: static;
		width: auto;
		transform: none;
		justify-content: flex-start;
		margin: 0 0.75rem;
	}
	.card {
		position: relative;
		width: 3.1rem;
		height: 4.4rem;
		padding: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		border-radius: 8px;
		border: 3px solid var(--accent);
		background: #fbf6e7;
		color: var(--accent);
		font: inherit;
		cursor: pointer;
	}
	.value {
		font-size: 1.5rem;
		font-weight: 800;
		line-height: 1;
	}
	.sorry .value {
		font-size: 0.95rem;
		transform: rotate(-55deg);
	}
	.stuck .value {
		opacity: 0.45;
	}
	.sorry.stuck .value {
		font-size: 0.85rem;
		transform: translateY(-0.35rem) rotate(-45deg);
	}
	.note {
		position: absolute;
		bottom: 0.15rem;
		font-size: 0.62rem;
		color: #4a4436;
	}
	.card:hover:not(:disabled) {
		transform: translateY(-3px);
	}
	.card.faded {
		opacity: 0.4;
	}
	.card.picked,
	.card.choice {
		outline: 3px solid #f6c454;
		outline-offset: 1px;
		transform: translateY(-3px);
	}
	.card:focus-visible {
		outline: 3px solid #f6c454;
		outline-offset: 2px;
	}
	.card:disabled {
		cursor: default;
		opacity: 0.6;
	}
	.reveal,
	.confirm {
		padding: 0.6rem 1rem;
		border-radius: 8px;
		border: 2px solid var(--accent);
		background: #fbf6e7;
		color: #1b1710;
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
