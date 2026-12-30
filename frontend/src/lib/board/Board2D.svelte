<script lang="ts">
	import { untrack } from 'svelte';

	import type { CameraCommand, HighlightState, StepCommand } from './BoardCanvas.svelte';
	import { cardLabel } from './cards';
	import type { BoardGeometry, SpaceId } from './geometry';
	import type { PickHit } from './interaction';
	import {
		SCALE,
		boardRotation,
		planPlay,
		restingPoints,
		spacePoint,
		type Beat,
		type Point
	} from './planar';
	import type { BoardSkin } from './skins';
	import { sameTable, type GameStateView } from './state';
	import { easeInOutCubic, tween, wait } from './timeline';

	interface Props {
		geometry: BoardGeometry;
		skin: BoardSkin;
		gameState?: GameStateView;
		lastStep?: StepCommand;
		cameraCommand?: CameraCommand;
		highlights?: HighlightState;
		mode?: 'live' | 'replay';
		onStepStart?: (step: StepCommand) => void;
		onStepEnd?: (step: StepCommand) => void;
		onPick?: (hit: PickHit | null) => void;
		onHover?: (hit: PickHit | null) => void;
	}
	const {
		geometry,
		skin,
		gameState,
		lastStep,
		cameraCommand,
		highlights,
		mode = 'live',
		onStepStart,
		onStepEnd,
		onPick,
		onHover
	}: Props = $props();

	const FULL_VIEW = 106;
	const CELL = 11.4;
	const SLIDE_WIDTH = 4.6;
	const START_RADIUS = 13;
	const HOME_RADIUS = 11;
	const PAWN_RADIUS = 4.2;
	// Half the visible height per unit of 3D camera distance (45° lens, and
	// two world units per board unit).
	const VIEW_PER_RADIUS = Math.tan(Math.PI / 8) * (SCALE / 2);

	// ─── Pawns and animation ────────────────────────────────────────

	let pawns = $state<Point[][]>([]);
	/** State the pile is drawn from; lags `gameState` while plays animate. */
	let shown = $state.raw<GameStateView | null>(null);
	let discardActor = $state<number | null>(null);

	let previous: GameStateView | null = null;
	let processedNonce: number | null = null;
	let queue: Promise<void> = Promise.resolve();
	let generation = 0;

	function reducedMotion(): boolean {
		return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
	}

	function snap(state: GameStateView) {
		pawns = restingPoints(geometry, state.pawn_positions);
		shown = state;
	}

	async function run(beats: Beat[], stale: () => boolean) {
		for (const beat of beats) {
			if (stale()) return;
			await Promise.all([
				wait(beat.dwell ?? 0),
				...beat.tracks.map(async (track) => {
					for (const to of track.points) {
						const from = pawns[track.player]?.[track.pawn];
						if (!from || stale()) return;
						const [x, y] = from;
						await tween(
							track.ms,
							(t) => {
								if (stale()) return;
								pawns[track.player][track.pawn] = [x + (to[0] - x) * t, y + (to[1] - y) * t];
							},
							easeInOutCubic
						);
					}
				})
			]);
		}
	}

	function animate(prev: GameStateView, next: GameStateView, step: StepCommand) {
		const mine = generation;
		const stale = () => mine !== generation;
		queue = queue.then(async () => {
			if (stale()) return;
			onStepStart?.(step);
			if (!reducedMotion()) {
				await run(planPlay(geometry, prev, step.record, step.player), stale);
			}
			if (stale()) return;
			discardActor = step.player;
			snap(next);
			onStepEnd?.(step);
		});
	}

	$effect(() => {
		const state = gameState;
		const step = lastStep;
		if (!state) return;
		untrack(() => {
			const isNew = step !== undefined && step.nonce !== processedNonce;
			if (step) processedNonce = step.nonce;
			if (isNew && previous) {
				animate(previous, state, step);
			} else if (previous && sameTable(previous, state)) {
				// Only the pending decision changed; leave running animations alone.
			} else {
				generation++;
				discardActor = step?.player ?? null;
				snap(state);
			}
			previous = state;
		});
	});

	$effect(() => () => {
		generation++;
	});

	// ─── View ───────────────────────────────────────────────────────

	let rotation = $state(0);
	let zoom = $state<{ half: number; center: Point }>({ half: FULL_VIEW, center: [0, 0] });

	$effect(() => {
		const cmd = cameraCommand;
		if (!cmd) return;
		untrack(() => {
			if (cmd.targetAzimuth !== undefined) {
				rotation = boardRotation(cmd.targetAzimuth, rotation);
			}
			const half = (cmd.targetRadius ?? Infinity) * VIEW_PER_RADIUS;
			if (half >= SCALE) {
				zoom = { half: FULL_VIEW, center: [0, 0] };
				return;
			}
			const [x, , y] = cmd.targetPoint ?? [0, 0, 0];
			const a = (rotation * Math.PI) / 180;
			const [bx, by] = [(x * SCALE) / 2, (y * SCALE) / 2];
			zoom = {
				half,
				center: [bx * Math.cos(a) - by * Math.sin(a), bx * Math.sin(a) + by * Math.cos(a)]
			};
		});
	});

	const viewBox = $derived(
		`${zoom.center[0] - zoom.half} ${zoom.center[1] - zoom.half} ${zoom.half * 2} ${zoom.half * 2}`
	);

	// ─── Drawing helpers ────────────────────────────────────────────

	const colors = $derived(skin.palette.players);

	function sideOf(player: number): number {
		return gameState?.seat_sides?.[player] ?? player;
	}

	const spaces = $derived(
		geometry.spaces.map((s) => {
			const [x, y] = spacePoint(geometry, s.id);
			const kind = s.kind;
			if ('StartArea' in kind) {
				return { id: s.id, x, y, tilt: 0, shape: 'start' as const, side: kind.StartArea };
			}
			if ('Home' in kind) {
				return { id: s.id, x, y, tilt: 0, shape: 'home' as const, side: kind.Home };
			}
			const side = 'Safety' in kind ? kind.Safety[0] : null;
			return { id: s.id, x, y, tilt: s.tangent_deg, shape: 'cell' as const, side };
		})
	);

	const slides = $derived(
		geometry.slides.map((s) => {
			const [x1, y1] = spacePoint(geometry, s.head);
			const [x2, y2] = spacePoint(geometry, s.end);
			const angle = (Math.atan2(y2 - y1, x2 - x1) * 180) / Math.PI;
			return { key: s.head, x1, y1, x2, y2, angle, color: colors[s.owner] };
		})
	);

	const occupied = $derived(new Set(shown?.pawn_positions.flat()));

	function radiusOf(id: SpaceId): number {
		const shape = spaces.find((s) => s.id === id)?.shape;
		return shape === 'start' ? START_RADIUS + 1 : shape === 'home' ? HOME_RADIUS + 1 : 6;
	}

	/** Home and occupied spaces have something drawn under the label. */
	function isCovered(id: SpaceId): boolean {
		return occupied.has(id) || spaces.find((s) => s.id === id)?.shape !== 'cell';
	}

	const markColor = $derived(colors[sideOf(highlights?.currentPlayer ?? 0)] ?? '#888');
	const topCard = $derived(cardLabel(shown?.discard.at(-1)));
	const topColor = $derived(
		discardActor === null ? '#444' : (colors[sideOf(discardActor)] ?? '#444')
	);

	function isPawn(p: { player: number; pawn: number } | null | undefined, player: number, k: number) {
		return p != null && p.player === player && p.pawn === k;
	}

	function isMovable(player: number, pawn: number): boolean {
		return highlights?.movablePawns?.some((p) => isPawn(p, player, pawn)) ?? false;
	}

	// ─── Pointer input ──────────────────────────────────────────────

	function hitFrom(e: Event): PickHit | null {
		const el = (e.target as Element).closest<SVGElement>('[data-pawn], [data-space]');
		if (!el) return null;
		const { pawn, space } = el.dataset;
		if (pawn !== undefined) {
			const [player, index] = pawn.split(':').map(Number);
			return { kind: 'pawn', player, pawn: index };
		}
		return { kind: 'space', spaceId: Number(space) };
	}
</script>

{#snippet card(x: number, label: string | null, color: string)}
	<g transform="translate({x} 0)">
		<rect
			x="-10"
			y="-14"
			width="20"
			height="28"
			rx="2.4"
			fill={label ? '#FBF6E7' : 'none'}
			stroke={label ? color : 'currentColor'}
			stroke-width={label ? 1.4 : 0.5}
			opacity={label ? 1 : 0.35}
		/>
		{#if label}
			<text
				class="label"
				fill={color}
				font-size={label === 'Sorry!' ? 7 : 13}
				transform={label === 'Sorry!' ? 'rotate(-55)' : undefined}
			>
				{label}
			</text>
		{/if}
	</g>
{/snippet}

<!-- Keyboard play is handled by the parent, which owns selection. -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<svg
	class="board"
	class:live={mode === 'live'}
	{viewBox}
	role="img"
	aria-label="Sorry! board"
	onclick={mode === 'live' ? (e) => onPick?.(hitFrom(e)) : undefined}
	onpointermove={mode === 'live' ? (e) => onHover?.(hitFrom(e)) : undefined}
	onpointerleave={mode === 'live' ? () => onHover?.(null) : undefined}
>
	<g class="turn" style:transform="rotate({rotation}deg)">
		<rect x="-103" y="-103" width="206" height="206" rx="5" fill={skin.palette.board} />

		{#each spaces as s (s.id)}
			<g data-space={s.id}>
				{#if s.shape === 'cell'}
					<rect
						x={-CELL / 2}
						y={-(s.side === null ? CELL : 8.6) / 2}
						width={CELL}
						height={s.side === null ? CELL : 8.6}
						rx="1.2"
						transform="translate({s.x} {s.y}) rotate({s.side === null ? s.tilt : s.tilt + 90})"
						fill={s.side === null ? skin.palette.trackTile : colors[s.side]}
						class="cell"
					/>
				{:else}
					<circle
						cx={s.x}
						cy={s.y}
						r={s.shape === 'start' ? START_RADIUS : HOME_RADIUS}
						fill={colors[s.side]}
						class="cell"
					/>
				{/if}
			</g>
		{/each}

		<g class="passive">
			{#each slides as s (s.key)}
				<line
					x1={s.x1}
					y1={s.y1}
					x2={s.x2}
					y2={s.y2}
					stroke={s.color}
					stroke-width={SLIDE_WIDTH}
				/>
				<circle cx={s.x2} cy={s.y2} r="3.9" fill={s.color} />
				<path
					d="M -3.4 -4.2 L 4.4 0 L -3.4 4.2 Z"
					fill={s.color}
					transform="translate({s.x1} {s.y1}) rotate({s.angle})"
				/>
			{/each}

			{#each spaces as s (s.id)}
				{#if s.shape !== 'cell' && !occupied.has(s.id)}
					<g transform="translate({s.x} {s.y})">
						<text class="label place" style:transform="rotate({-rotation}deg)">
							{s.shape === 'start' ? 'START' : 'HOME'}
						</text>
					</g>
				{/if}
			{/each}

			<g class="turn" style:transform="rotate({-rotation}deg)">
				{#if (shown?.deck_remaining ?? 0) > 0}
					<g transform="translate(-13 0)">
						<rect x="-10" y="-14" width="20" height="28" rx="2.4" class="deck" />
						<text class="label" fill="#fff" font-size="7">{shown?.deck_remaining}</text>
					</g>
				{/if}
				{@render card(13, topCard, topColor)}
			</g>

			{#if highlights?.lockedDestination != null}
				{@const [x, y] = spacePoint(geometry, highlights.lockedDestination)}
				<circle cx={x} cy={y} r={radiusOf(highlights.lockedDestination)} class="ring locked" stroke={markColor} />
			{/if}
			{#each highlights?.destinations ?? [] as id (id)}
				{@const [x, y] = spacePoint(geometry, id)}
				<circle
					cx={x}
					cy={y}
					r={radiusOf(id)}
					class="ring"
					class:active={id === highlights?.activeDestination}
					class:partial={highlights?.partial?.has(id)}
					class:numbered={highlights?.labels?.has(id) && !isCovered(id)}
					stroke={markColor}
					fill={id === highlights?.activeDestination ? markColor : 'transparent'}
				/>
			{/each}
		</g>

		{#each pawns as row, player (player)}
			{#each row as [x, y], k (k)}
				<g
					data-pawn="{player}:{k}"
					transform="translate({x} {y})"
					class:movable={isMovable(player, k)}
				>
					{#if isPawn(highlights?.selectedPawn, player, k) || isPawn(highlights?.lockedPawn, player, k)}
						<circle r={PAWN_RADIUS + 2} class="halo" />
					{:else if isMovable(player, k)}
						<circle r={PAWN_RADIUS + 1.4} class="hint" />
					{/if}
					<circle r={PAWN_RADIUS} fill={colors[sideOf(player)]} class="pawn" />
					<circle r={PAWN_RADIUS * 0.45} class="pawn-top" />
				</g>
			{/each}
		{/each}

		<g class="passive">
			{#each highlights?.labels ?? [] as [id, text] (id)}
				{@const [x, y] = spacePoint(geometry, id)}
				<g transform="translate({x} {y})">
					<text
						class="label steps"
						class:outlined={isCovered(id) || id === highlights?.activeDestination}
						class:small={text.length > 2}
						style:transform="rotate({-rotation}deg)"
					>
						{text}
					</text>
				</g>
			{/each}
		</g>
	</g>
</svg>

<style>
	.board {
		display: block;
		width: 100%;
		height: 100%;
		color: #23201a;
		user-select: none;
		touch-action: manipulation;
	}
	:global(.app[data-skin='dark']) .board {
		color: #e8ecf2;
	}
	.live [data-pawn],
	.live [data-space] {
		cursor: pointer;
	}
	.turn {
		transform-origin: 0 0;
		transition: transform 500ms ease-in-out;
	}
	.passive {
		pointer-events: none;
	}
	.cell {
		stroke: rgba(0, 0, 0, 0.28);
		stroke-width: 0.5;
	}
	.label {
		text-anchor: middle;
		dominant-baseline: central;
		font-weight: 800;
	}
	.place {
		font-size: 4px;
		fill: rgba(0, 0, 0, 0.6);
		letter-spacing: 0.03em;
	}
	.deck {
		fill: #7a3b3b;
		stroke: rgba(0, 0, 0, 0.45);
		stroke-width: 0.8;
	}
	.pawn {
		stroke: #14110c;
		stroke-width: 1.1;
	}
	.pawn-top {
		fill: rgba(255, 255, 255, 0.55);
	}
	.halo {
		fill: #fff;
		stroke: #14110c;
		stroke-width: 0.8;
	}
	.hint {
		fill: none;
		stroke: #fff;
		stroke-width: 1.4;
		animation: pulse 1.4s ease-in-out infinite;
	}
	.ring {
		stroke-width: 2;
		fill-opacity: 0.55;
	}
	.ring.partial {
		stroke-dasharray: 2.6 2.1;
	}
	.ring.numbered:not(.active) {
		fill: #fbf6e7;
		fill-opacity: 0.92;
	}
	.steps {
		font-size: 7.5px;
		fill: #1b1710;
		letter-spacing: -0.02em;
	}
	.steps.small {
		font-size: 5.2px;
	}
	.steps.outlined {
		fill: #fff;
		stroke: #14110c;
		stroke-width: 1.8;
		stroke-linejoin: round;
		paint-order: stroke;
	}
	.ring.locked {
		fill: none;
		opacity: 0.45;
	}
	@keyframes pulse {
		50% {
			opacity: 0.25;
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.turn {
			transition: none;
		}
		.hint {
			animation: none;
		}
	}
</style>
