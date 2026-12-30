<script lang="ts">
	import { tick } from 'svelte';
	import type {
		CameraCommand,
		HighlightState,
		StepCommand
	} from '#lib/board/BoardCanvas.svelte';
	import BoardView from '#lib/board/BoardView.svelte';
	import type { BoardGeometry, SpaceId } from '#lib/board/geometry.ts';
	import type { BoardSkin } from '#lib/board/skins.ts';
	import type { GameStateView } from '#lib/board/state.ts';
	import type { CameraView } from '#lib/board/renderer.ts';
	import type { PickHit } from '#lib/board/interaction.ts';
	import type {
		Move,
		PlayerAction,
		ActionNeeded,
		SplitLeg
	} from '#lib/board/actions.ts';
	import {
		landingLabels,
		landings,
		matchOpponentPickMove,
		matchSinglePickMove,
		matchSplitFirstLeg,
		matchSplitSecondLeg,
		onlyPassIsLegal,
		pickablePawns,
		sortDestinationsByDistance,
		type Landing
	} from '#lib/board/selection.ts';
	import { describeAction } from '#lib/board/a11y.ts';
	import type { CardPicker } from '#lib/play/card-picker.svelte.ts';
	import type { ViewerSeat } from '#lib/play/types.ts';

	interface Props {
		controller: CardPicker;
		viewer: ViewerSeat;
		skin: BoardSkin;
		/** The hand is face down, so don't give its cards away. */
		handCovered: boolean;
		autoStep: boolean;
		autoPass: boolean;
		preferSwap11: boolean;
		cameraCommand: CameraCommand | undefined;
		onCameraOrbit: () => void;
		onAnnouncement: (text: string) => void;
		/** Bindable — parent HUD reads pendingLeg1 to render the split status. */
		pendingLeg1?: SplitLeg | null;
		/** Bindable — parent uses this to show/hide Pass and Cancel-split. */
		selectedPawn?: { player: number; pawn: number } | null;
		/** Bindable — a space several pawns or cards can reach, waiting for the
		 *  player to say which one. */
		pendingTarget?: SpaceId | null;
		/** Bindable — the cards to choose between for `pendingTarget`. */
		cardChoices?: number[] | null;
	}

	let {
		controller,
		viewer,
		skin,
		handCovered,
		autoStep,
		autoPass,
		preferSwap11,
		cameraCommand,
		onCameraOrbit,
		onAnnouncement,
		pendingLeg1 = $bindable(null),
		selectedPawn = $bindable(null),
		pendingTarget = $bindable(null),
		cardChoices = $bindable(null)
	}: Props = $props();

	let activeDestIdx = $state<number | null>(null);
	let lastStep = $derived(controller.lastStep);

	// Every action brings a new state, so clear any in-flight selection.
	// Without this a `pendingLeg1` from a Split-7 bleeds into the next turn
	// and locks the board. `lastStep` can't drive it: online play has none.
	$effect(() => {
		void controller.gameState;
		selectedPawn = null;
		pendingLeg1 = null;
		activeDestIdx = null;
	});

	$effect(() => {
		void controller.gameState;
		void pendingLeg1;
		void selectedPawn;
		pendingTarget = null;
	});

	$effect(() => {
		void controller.gameState;
		if (viewer !== null && controller.gameState?.current_player === viewer) {
			void controller.readHand();
		}
	});

	const gameOver = $derived(controller.gameOver);

	const viewerCanMove = $derived.by(() => {
		const s = controller.gameState;
		if (!s || controller.stepping || gameOver || viewer === null) return false;
		const an = s.action_needed;
		return an.type === 'ChooseMove' && an.player === viewer;
	});

	/** Moves for each card in the hand, while the player looks at a pawn before
	 *  picking a card. */
	const handMoves = $derived.by(() => {
		const an = controller.gameState?.action_needed;
		if (controller.stepping || gameOver || handCovered || viewer === null) return null;
		return an?.type === 'ChooseCard' && an.player === viewer ? controller.handMoves : null;
	});

	/** Every move on offer: the picked card's, or the whole hand's. */
	const moves = $derived.by<Move[]>(() => {
		const an = controller.gameState?.action_needed;
		if (viewerCanMove && an?.type === 'ChooseMove') return an.legal_moves;
		return handMoves?.flat() ?? [];
	});

	const allLandings = $derived(
		landings(moves, controller.gameState?.pawn_positions ?? [], pendingLeg1)
	);

	/** What the board marks: every option until the player narrows it down. */
	const shownLandings = $derived.by(() => {
		// A whole hand on every pawn is too much to read, so wait for a pawn.
		if (handMoves && !selectedPawn) return [];
		return allLandings.filter(
			(l) =>
				(!selectedPawn || l.pawn === selectedPawn.pawn) &&
				(pendingTarget === null || l.space === pendingTarget)
		);
	});

	/** The selected pawn's landings, in board order for the arrow keys. */
	const legalDestinations = $derived.by<SpaceId[]>(() => {
		const s = controller.gameState;
		if (!s || !selectedPawn) return [];
		const raw = [...new Set(shownLandings.map((l) => l.space))];
		const geom = controller.geometry;
		const from = s.pawn_positions[selectedPawn.player]?.[selectedPawn.pawn];
		if (!geom || from === undefined) return raw;
		return sortDestinationsByDistance(geom, sideOf(s, selectedPawn.player), from, raw);
	});

	const movablePawns = $derived.by(() => {
		if (viewer === null) return [];
		return pickablePawns(viewer, moves).filter(
			(p) =>
				p.pawn !== pendingLeg1?.pawn &&
				(pendingTarget === null || shownLandings.some((l) => l.pawn === p.pawn))
		);
	});

	const highlights = $derived.by<HighlightState>(() => ({
		destinations: [...new Set(shownLandings.map((l) => l.space))],
		labels: landingLabels(shownLandings),
		partial: new Set(
			shownLandings
				.map((l) => l.space)
				.filter((id) => shownLandings.every((l) => l.space !== id || l.split))
		),
		activeDestination:
			activeDestIdx != null && activeDestIdx < legalDestinations.length
				? legalDestinations[activeDestIdx]
				: pendingTarget,
		selectedPawn,
		lockedPawn:
			pendingLeg1 && viewer !== null ? { player: viewer, pawn: pendingLeg1.pawn } : null,
		lockedDestination: pendingLeg1 ? pendingLeg1.to : null,
		currentPlayer: controller.gameState?.current_player ?? 0,
		movablePawns
	}));

	function sideOf(gs: GameStateView, player: number): number {
		return gs.seat_sides?.[player] ?? player;
	}

	function cancelSplit() {
		pendingLeg1 = null;
		selectedPawn = null;
	}

	function onPick(hit: PickHit | null) {
		const s = controller.gameState;
		if (handMoves && s) {
			pickFromHand(hit, s);
			return;
		}
		if (!s || !viewerCanMove) return;
		const an = s.action_needed;
		if (an.type !== 'ChooseMove') return;

		if (hit === null) {
			selectedPawn = null;
			pendingTarget = null;
			return;
		}

		hit = redirectStartClick(hit, an.player, s, controller.geometry);

		if (hit.kind === 'pawn') {
			const { player, pawn } = hit;
			const ownPickable = pickablePawns(an.player, an.legal_moves).some(
				(p) => p.player === player && p.pawn === pawn
			);
			if (ownPickable) {
				const at = s.pawn_positions[player][pawn];
				const locked = pendingLeg1?.pawn === pawn;
				if (pendingTarget !== null && shownLandings.some((l) => l.pawn === pawn)) {
					land(pawn, { kind: 'space', spaceId: pendingTarget }, an, s);
					return;
				}
				// A split can land where another of your pawns is about to leave.
				const landsHere =
					(locked || (selectedPawn && selectedPawn.pawn !== pawn)) &&
					shownLandings.some((l) => l.space === at);
				if (!landsHere) {
					if (locked) return;
					// Tapping the selected pawn again shows every option.
					selectedPawn = selectedPawn?.pawn === pawn ? null : { player, pawn };
					pendingTarget = null;
					return;
				}
				hit = { kind: 'space', spaceId: at };
			}
		}

		if (selectedPawn) {
			land(selectedPawn.pawn, hit, an, s);
			return;
		}
		const space = hit.kind === 'space' ? hit.spaceId : s.pawn_positions[hit.player]?.[hit.pawn];
		const movers = new Set(allLandings.filter((l) => l.space === space).map((l) => l.pawn));
		if (movers.size > 1) {
			pendingTarget = space;
			return;
		}
		pendingTarget = null;
		for (const pawn of movers) land(pawn, hit, an, s);
	}

	/** A tap with no card picked: choose a pawn, then a space plays the card
	 *  that reaches it. */
	function pickFromHand(hit: PickHit | null, s: GameStateView) {
		pendingTarget = null;
		if (hit === null || viewer === null) {
			selectedPawn = null;
			return;
		}
		hit = redirectStartClick(hit, viewer, s, controller.geometry);
		if (hit.kind === 'pawn' && hit.player === viewer) {
			const { player, pawn } = hit;
			const same = selectedPawn?.pawn === pawn;
			selectedPawn = !same && movablePawns.some((p) => p.pawn === pawn) ? { player, pawn } : null;
			return;
		}
		const space = hit.kind === 'space' ? hit.spaceId : s.pawn_positions[hit.player]?.[hit.pawn];
		if (!selectedPawn || space === undefined) return;
		const cards = cardsReaching(selectedPawn.pawn, space, s);
		if (cards.length === 0) return;
		if (new Set(cards.map((i) => cardAt(i, s))).size === 1) {
			void playFromHand(cards[0], selectedPawn.pawn, hit);
		} else {
			pendingTarget = space;
		}
	}

	function cardAt(index: number, s: GameStateView): string | undefined {
		return s.action_needed.type === 'ChooseCard' ? s.action_needed.hand[index] : undefined;
	}

	/** Where in the hand the cards are that take `pawn` to `space`. */
	function cardsReaching(pawn: number, space: SpaceId, s: GameStateView): number[] {
		return (handMoves ?? []).flatMap((m, i) =>
			landings(m, s.pawn_positions).some((l) => l.pawn === pawn && l.space === space) ? [i] : []
		);
	}

	async function playFromHand(index: number, pawn: number, hit: PickHit) {
		await controller.pick(index);
		// Picking clears the selection; let that finish before locking in a split.
		await tick();
		const s = controller.gameState;
		if (controller.pickedIndex !== index || s?.action_needed.type !== 'ChooseMove') return;
		land(pawn, hit, s.action_needed, s);
	}

	/** Pick a card from the hand, finishing the move if the board was waiting
	 *  for one. */
	export function chooseCard(index: number) {
		if (selectedPawn && pendingTarget !== null && cardChoices?.includes(index)) {
			void playFromHand(index, selectedPawn.pawn, { kind: 'space', spaceId: pendingTarget });
		} else {
			void controller.pick(index);
		}
	}

	$effect(() => {
		const s = controller.gameState;
		cardChoices =
			s && handMoves && selectedPawn && pendingTarget !== null
				? cardsReaching(selectedPawn.pawn, pendingTarget, s)
				: null;
	});

	/** Move `pawn` to what was tapped, or lock in the first half of a 7. */
	function land(
		pawn: number,
		hit: PickHit,
		an: Extract<ActionNeeded, { type: 'ChooseMove' }>,
		s: GameStateView
	) {
		const positions = s.pawn_positions;
		let targetSpace: SpaceId | null = null;
		let targetOpponent: { player: number; pawn: number } | null = null;
		if (hit.kind === 'space') {
			targetSpace = hit.spaceId;
			for (let p = 0; p < s.num_players; p++) {
				if (p === an.player) continue;
				const idx = positions[p]?.indexOf(targetSpace);
				if (idx !== undefined && idx >= 0) {
					targetOpponent = { player: p, pawn: idx };
					break;
				}
			}
		} else {
			targetOpponent = { player: hit.player, pawn: hit.pawn };
			const space = positions[hit.player]?.[hit.pawn];
			if (space !== undefined) targetSpace = space;
		}

		if (pendingLeg1) {
			if (targetSpace == null) return;
			const action = matchSplitSecondLeg(
				an.legal_moves,
				pendingLeg1,
				pawn,
				targetSpace
			);
			if (action) void controller.commitAction(action);
			return;
		}

		const spaceMatch =
			targetSpace != null
				? matchSinglePickMove(an.legal_moves, pawn, targetSpace)
				: null;
		const swapMatch = targetOpponent
			? matchOpponentPickMove(
					an.legal_moves,
					pawn,
					targetOpponent.player,
					targetOpponent.pawn
				)
			: null;
		let chosen: PlayerAction | null;
		if (
			spaceMatch &&
			swapMatch &&
			spaceMatch.type === 'PlayMove' &&
			swapMatch.type === 'PlayMove' &&
			spaceMatch.mv.type !== swapMatch.mv.type
		) {
			chosen = preferSwap11 ? swapMatch : spaceMatch;
		} else {
			chosen = spaceMatch ?? swapMatch;
		}
		if (chosen) {
			void controller.commitAction(chosen);
			return;
		}

		if (targetSpace != null) {
			const firstLeg = matchSplitFirstLeg(an.legal_moves, pawn, targetSpace);
			if (firstLeg) {
				pendingLeg1 = firstLeg;
				selectedPawn = null;
			}
		}
	}

	function redirectStartClick(
		hit: PickHit,
		player: number,
		gs: GameStateView,
		geom: BoardGeometry | null
	): PickHit {
		if (!geom) return hit;
		const side = sideOf(gs, player);
		let startSpace: SpaceId | null = null;
		if (hit.kind === 'space') {
			const spaceId = hit.spaceId;
			const layout = geom.spaces.find((s) => s.id === spaceId);
			if (layout && 'StartArea' in layout.kind && layout.kind.StartArea === side) {
				startSpace = spaceId;
			}
		} else if (hit.player === player) {
			const pawnPos = gs.pawn_positions[hit.player]?.[hit.pawn];
			if (pawnPos !== undefined) {
				const layout = geom.spaces.find((s) => s.id === pawnPos);
				if (layout && 'StartArea' in layout.kind && layout.kind.StartArea === side) {
					startSpace = pawnPos;
				}
			}
		}
		if (startSpace === null) return hit;
		const candidate = pickablePawns(player, moves).find(
			(p) => gs.pawn_positions[p.player]?.[p.pawn] === startSpace
		);
		if (!candidate) return hit;
		return { kind: 'pawn', player: candidate.player, pawn: candidate.pawn };
	}

	function onHover(hit: PickHit | null) {
		if ((!viewerCanMove && !handMoves) || hit === null) return;
		const s = controller.gameState;
		if (!s) return;
		let hoveredSpace: SpaceId | null = null;
		if (hit.kind === 'space') {
			hoveredSpace = hit.spaceId;
		} else if (hit.player !== viewer) {
			const space = s.pawn_positions[hit.player]?.[hit.pawn];
			if (space !== undefined) hoveredSpace = space;
		}
		if (hoveredSpace === null) return;
		const idx = legalDestinations.indexOf(hoveredSpace);
		if (idx >= 0) activeDestIdx = idx;
	}

	function onStepEnd(step: StepCommand) {
		const geom = controller.geometry;
		if (geom) {
			onAnnouncement(describeAction(step.record, step.player, geom, controller.gameState?.seat_sides));
		}
		if (canAutoStep()) void controller.stepBot();
	}

	function canAutoStep(): boolean {
		if (!autoStep) return false;
		if (controller.stepping || gameOver) return false;
		const s = controller.gameState;
		if (!s) return false;
		const an = s.action_needed;
		if (an.type !== 'ChooseMove' && an.type !== 'ChooseCard') return false;
		return an.player !== viewer && !controller.isLocalHuman(an.player);
	}

	$effect(() => {
		void autoStep;
		void controller.gameState;
		if (canAutoStep()) void controller.stepBot();
	});

	$effect(() => {
		void legalDestinations;
		if (legalDestinations.length === 0) {
			activeDestIdx = null;
		} else if (activeDestIdx === null || activeDestIdx >= legalDestinations.length) {
			activeDestIdx = 0;
		}
	});

	function shouldAutoPass(): boolean {
		if (!autoPass || controller.stepping || gameOver) return false;
		const s = controller.gameState;
		if (!s) return false;
		const an = s.action_needed;
		if (an.type !== 'ChooseMove') return false;
		// In pass-and-play the view doesn't turn for a forced pass, so pass for
		// whichever local player is up.
		if (an.player !== viewer && !controller.isLocalHuman(an.player)) return false;
		return onlyPassIsLegal(an.legal_moves);
	}

	$effect(() => {
		if (!shouldAutoPass()) return;
		const timer = setTimeout(() => {
			if (!shouldAutoPass()) return;
			const an = controller.gameState?.action_needed;
			if (an?.type !== 'ChooseMove') return;
			const nonPassCount = an.legal_moves.filter((m) => m.type !== 'Pass').length;
			if (nonPassCount > 0) return;
			void controller.passFor(an.player);
		}, 500);
		return () => clearTimeout(timer);
	});

	function onKeyDown(e: KeyboardEvent) {
		const s = controller.gameState;
		if (!s || viewer === null || moves.length === 0) return;
		// Until a card or pawn is picked, Tab and Enter belong to the hand.
		if (handMoves && (!selectedPawn || e.key === 'Tab')) return;

		const target = e.target as Element | null;
		if (target && (target.tagName === 'BUTTON' || target.tagName === 'INPUT' || target.tagName === 'SELECT')) return;

		if (e.key === 'Escape') {
			e.preventDefault();
			if (pendingLeg1) cancelSplit();
			else selectedPawn = null;
			pendingTarget = null;
			return;
		}
		if (e.key === 'Tab') {
			const pawns = pickablePawns(viewer, moves);
			if (pawns.length === 0) return;
			const cyclable = pendingLeg1 ? pawns.filter((p) => p.pawn !== pendingLeg1!.pawn) : pawns;
			if (cyclable.length === 0) return;
			e.preventDefault();
			const currentIdx = selectedPawn
				? cyclable.findIndex(
						(p) => p.player === selectedPawn!.player && p.pawn === selectedPawn!.pawn
					)
				: -1;
			const delta = e.shiftKey ? -1 : 1;
			const nextIdx = (currentIdx + delta + cyclable.length) % cyclable.length;
			selectedPawn = cyclable[nextIdx];
			activeDestIdx = null;
			return;
		}
		if (
			e.key === 'ArrowLeft' ||
			e.key === 'ArrowRight' ||
			e.key === 'ArrowUp' ||
			e.key === 'ArrowDown'
		) {
			if (legalDestinations.length === 0) return;
			e.preventDefault();
			const delta = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : -1;
			const base = activeDestIdx ?? -1;
			const next = (base + delta + legalDestinations.length) % legalDestinations.length;
			activeDestIdx = next;
			return;
		}
		if (e.key === 'Enter' || e.key === ' ') {
			if (!selectedPawn) {
				const pawns = pickablePawns(viewer, moves);
				if (pawns.length > 0) {
					e.preventDefault();
					selectedPawn = pawns[0];
				}
				return;
			}
			if (legalDestinations.length === 0) return;
			e.preventDefault();
			const idx = activeDestIdx ?? 0;
			const space = legalDestinations[idx];
			onPick({ kind: 'space', spaceId: space });
			return;
		}
	}
</script>

<svelte:window onkeydown={onKeyDown} />

<div class="canvas-wrap">
	{#if controller.error}
		<p class="msg error">Error: {controller.error}</p>
	{:else if !controller.geometry || !controller.gameState}
		<p class="msg">Loading board…</p>
	{:else}
		<BoardView
			geometry={controller.geometry}
			{skin}
			gameState={controller.gameState}
			{lastStep}
			{cameraCommand}
			{highlights}
			onUserOrbit={onCameraOrbit}
			{onStepEnd}
			{onPick}
			{onHover}
		/>
	{/if}
</div>

<style>
	.canvas-wrap {
		flex: 1 1 0;
		min-height: 0;
		position: relative;
	}
	.msg {
		padding: 2rem;
		text-align: center;
	}
	.error {
		color: salmon;
	}
</style>
