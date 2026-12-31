<script lang="ts">
	import { cardLabel } from '#lib/board/cards.ts';
	import type { BoardSkin } from '#lib/board/skins.ts';
	import { isGameOver, type GameStateView } from '#lib/board/state.ts';
	import type { StepCommand } from '#lib/board/BoardCanvas.svelte';
	import { PLAYER_NAMES, PLACEMENT_ORDINAL, type PlaySetup, type ViewerSeat } from '#lib/play/types.ts';
	import { botAt } from '#lib/play/bot-names.ts';
	import type { SplitLeg } from '#lib/board/actions.ts';

	interface Props {
		skin: BoardSkin;
		gameState: GameStateView | null;
		setup: PlaySetup;
		lastStep: StepCommand | undefined;
		viewer: ViewerSeat;
		pendingLeg1: SplitLeg | null;
		lastAnnouncement: string;
	}

	const {
		skin,
		gameState,
		setup,
		lastStep,
		viewer,
		pendingLeg1,
		lastAnnouncement
	}: Props = $props();

	/** Engine player → board side (color). Falls back to identity when
	 *  the engine didn't emit `seat_sides` (older payloads). */
	function sideOf(p: number): number {
		return gameState?.seat_sides?.[p] ?? p;
	}

	/** A player's color, and their name if they're a bot. */
	function labelOf(p: number): string {
		const side = sideOf(p);
		const color = PLAYER_NAMES[side] ?? `P${side}`;
		const bot = botAt(setup, p);
		return bot ? `${color} (${bot.name})` : color;
	}

	const turnLabel = $derived.by(() => {
		const s = gameState;
		if (!s) return '';
		if (isGameOver(s) && s.winners.length > 0) {
			return `Game over — ${labelOf(s.winners[0])} wins`;
		}
		if (s.truncated) return 'Game over (truncated)';
		return `Turn ${s.turn_count + 1} · ${labelOf(s.current_player)}`;
	});

	const lastPlayedLabel = $derived.by(() => {
		const step = lastStep;
		if (!step) return null;
		return {
			label: cardLabel(step.record.card) ?? step.record.card,
			color: skin.palette.players[sideOf(step.player)]
		};
	});

	const pawnsHome = $derived.by(() => {
		const s = gameState;
		if (!s) return [] as number[];
		// A pawn is home when its space is this player's Home space. We
		// don't have direct access to the geometry here, so rely on the
		// convention that Home is the final space reachable from safety —
		// defer to a simple fallback: count pawns at the same "home" space
		// tag is awkward without geometry, so expose just pawn positions'
		// distinct-from-start count as a proxy until a better signal exists.
		// For now: the engine already lists winners when 4 pawns are home,
		// and partial progress isn't numerically shown.
		const res: number[] = new Array(s.num_players).fill(0);
		// Count pawns that are *not* on a Start-like space using a tag
		// lookup would require geometry; instead, show an approximation
		// from `winners`: a winning player has all 4 home.
		for (const w of s.winners) res[w] = 4;
		return res;
	});

	const isYourTurn = $derived(
		!!gameState &&
			viewer !== null &&
			gameState.current_player === viewer &&
			!isGameOver(gameState)
	);
</script>

<div class="hud">
	<div class="lhs">
		<span class="turn" aria-live="polite">{turnLabel}</span>
		{#if lastPlayedLabel}
			<span class="card-chip" style:color={lastPlayedLabel.color}>
				{lastPlayedLabel.label}
			</span>
		{/if}
		{#if isYourTurn && viewer !== null}
			<span class="you-up" style:color={skin.palette.players[sideOf(viewer)]}>
				Your turn
			</span>
		{/if}
		{#if pendingLeg1}
			<span class="split-status">
				Split 7: {pendingLeg1.steps} for the first pawn. Now pick another pawn to move {7 - pendingLeg1.steps}.
			</span>
		{/if}
	</div>

	<div class="rhs">
		{#if gameState && !isGameOver(gameState)}
			<ul class="seat-strip" aria-label="Seats">
				{#each Array(gameState.num_players) as _, p (p)}
					{@const bot = botAt(setup, p)}
					<li>
						<span
							class="seat-dot"
							class:current={p === gameState.current_player}
							style:background={skin.palette.players[sideOf(p)]}
							title="{PLAYER_NAMES[sideOf(p)] ?? `P${sideOf(p)}`}{p === gameState.current_player ? ' (up)' : ''}"
						></span>
						<span class="visually-hidden">{PLAYER_NAMES[sideOf(p)] ?? `P${sideOf(p)}`}</span>
						{#if bot}
							<span class="bot-name">{bot.name}</span>
							<span class="strategy">· {bot.strategy}</span>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
		{#if gameState && gameState.winners.length > 0}
			<div class="placements" role="status">
				{#each gameState.winners as player, i (player)}
					<span class="place" style:border-color={skin.palette.players[sideOf(player)]}>
						{PLACEMENT_ORDINAL[i] ?? `${i + 1}th`}
						{labelOf(player)}
					</span>
				{/each}
			</div>
		{/if}
	</div>

	<div class="visually-hidden" aria-live="polite" aria-atomic="true">
		{lastAnnouncement}
	</div>
</div>

<style>
	.hud {
		display: flex;
		align-items: center;
		gap: 1rem;
		padding: 0.5rem 1rem;
		flex-wrap: wrap;
		background: rgba(0, 0, 0, 0.25);
		border-bottom: 1px solid rgba(255, 255, 255, 0.08);
		flex: 0 0 auto;
	}
	:global(.app[data-skin='light']) .hud {
		background: rgba(0, 0, 0, 0.05);
		border-bottom-color: rgba(0, 0, 0, 0.08);
	}
	.lhs {
		display: flex;
		gap: 0.75rem;
		align-items: baseline;
		flex-wrap: wrap;
		flex: 1 1 12rem;
		min-width: 0;
	}
	.rhs {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
		align-items: center;
	}
	.turn {
		font-size: 0.95rem;
		font-weight: 600;
	}
	.card-chip {
		font-weight: 700;
		font-size: 1.4rem;
		font-variant-numeric: tabular-nums;
		letter-spacing: 0.02em;
		padding: 0.1rem 0.6rem;
		border-radius: 4px;
		background: rgba(0, 0, 0, 0.3);
	}
	:global(.app[data-skin='light']) .card-chip {
		background: rgba(255, 255, 255, 0.6);
	}
	.you-up {
		font-weight: 600;
		font-size: 0.9rem;
	}
	.split-status {
		font-size: 0.85rem;
		color: #f2db88;
	}
	:global(.app[data-skin='light']) .split-status {
		color: #6b4e00;
	}
	.seat-strip {
		display: flex;
		flex-wrap: wrap;
		gap: 0.2rem 0.75rem;
		align-items: center;
		margin: 0;
		padding: 0;
		list-style: none;
		font-size: 0.85rem;
	}
	.seat-strip li {
		position: relative;
		display: flex;
		gap: 0.5rem;
		align-items: center;
		min-width: 0;
	}
	.bot-name {
		overflow-wrap: anywhere;
		min-width: 0;
	}
	.strategy {
		font-size: 0.75rem;
		opacity: 0.7;
		white-space: nowrap;
	}
	.seat-dot {
		flex: 0 0 auto;
		width: 12px;
		height: 12px;
		border-radius: 50%;
		opacity: 0.5;
		transition: transform 220ms ease-out, opacity 220ms ease-out;
	}
	.seat-dot.current {
		opacity: 1;
		transform: scale(1.45);
		outline: 2px solid rgba(246, 196, 84, 0.75);
		outline-offset: 2px;
		animation: seat-pulse 1.6s ease-in-out infinite;
	}
	@keyframes seat-pulse {
		0%,
		100% {
			box-shadow: 0 0 0 0 rgba(246, 196, 84, 0.6);
		}
		50% {
			box-shadow: 0 0 0 5px rgba(246, 196, 84, 0);
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.seat-dot.current {
			animation: none;
		}
	}
	.placements {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
		font-size: 0.85rem;
		font-weight: 600;
	}
	.place {
		padding: 0.15rem 0.4rem;
		border: 2px solid;
		border-radius: 5px;
	}
	/* The turn card still shows each bot's strategy on small screens. */
	@media (max-width: 640px) {
		.strategy {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip: rect(0, 0, 0, 0);
		}
	}
	.visually-hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		padding: 0;
		margin: -1px;
		overflow: hidden;
		clip: rect(0, 0, 0, 0);
		white-space: nowrap;
		border: 0;
	}
</style>
