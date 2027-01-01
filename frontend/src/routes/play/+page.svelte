<script lang="ts">
	import { onDestroy } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { CameraCommand } from '#lib/board/BoardCanvas.svelte';
	import type { CameraView } from '#lib/board/renderer.ts';
	import { isGameOver } from '#lib/board/state.ts';
	import { boardView } from '#lib/board/view-mode.svelte.ts';
	import { onlyPassIsLegal, passIsLegal } from '#lib/board/selection.ts';
	import type { ActionNeeded, SplitLeg } from '#lib/board/actions.ts';
	import { LocalController } from '#lib/play/local-controller.svelte.ts';
	import { localHistory, submitLocalGame } from '#lib/play/local-history.svelte.ts';
	import { onSignIn } from '#lib/play/accounts.svelte.ts';
	import { CardPicker } from '#lib/play/card-picker.svelte.ts';
	import { OnlineController } from '#lib/play/online-controller.svelte.ts';
	import {
		activeSeatSides,
		type ViewerSeat
	} from '#lib/play/types.ts';
	import { edgeAzimuthForSide } from '#lib/play/seating.ts';
	import { useTheme } from '#lib/theme-context.svelte.ts';
	import LocalPreGame from '#lib/components/play/LocalPreGame.svelte';
	import Hud from '#lib/components/play/Hud.svelte';
	import PlayControls from '#lib/components/play/PlayControls.svelte';
	import InteractiveBoard from '#lib/components/play/InteractiveBoard.svelte';
	import OnlineLobby from '#lib/components/play/OnlineLobby.svelte';
	import OnlineReplayButton from '#lib/components/play/OnlineReplayButton.svelte';
	import ReplayDrawer from '#lib/components/sim/ReplayDrawer.svelte';
	import GameReview from '#lib/components/sim/GameReview.svelte';
	let personalDialog = $state<HTMLDialogElement>();
	let reviewing = $state(false);
	import HandCards from '#lib/components/play/HandCards.svelte';
	import ActiveTurnCard from '#lib/components/play/ActiveTurnCard.svelte';

	const theme = useTheme();
	const narrow = new MediaQuery('(max-width: 959px), (max-height: 500px)');
	/** Keep the turn card and hand off the board: always in 2D, and on small
	 *  screens, where there's no spare room around the 3D board. */
	const docked = $derived(boardView.mode === '2d' || narrow.current);
	const local = new LocalController(submitLocalGame);
	const online = new OnlineController();

	// `/rooms/{code}` (an invite, a matchmaking link or a turn alert) lands
	// here as `?room=CODE`.
	const linkedRoom = page.url.searchParams.get('room');
	let mode = $state<'local' | 'online'>(linkedRoom ? 'online' : 'local');
	let viewer = $state<ViewerSeat>(0);
	let autoStep = $state(true);
	let autoPass = $state(true);
	let preferSwap11 = $state(false);
	let activePreset = $state<CameraView | null>('edge');
	let cameraCommand = $state<CameraCommand | undefined>(undefined);
	let lastAnnouncement = $state('');
	let selectedPawn = $state<{ player: number; pawn: number } | null>(null);
	let pendingLeg1 = $state<SplitLeg | null>(null);
	let pendingTarget = $state<number | null>(null);
	let cardChoices = $state<number[] | null>(null);
	let board = $state<InteractiveBoard>();
	let localNewGameRequested = $state(false);
	/** Pass-and-play: whether the current viewer has uncovered their hand. */
	let handShown = $state(false);

	onDestroy(() => {
		local.destroy();
		online.disconnect();
	});

	// An account's seat waits for its owner to sign in.
	$effect(() => {
		if (online.signInNeeded) return onSignIn(() => void online.reconnect());
	});

	// Show a room's own address while in it: a turn alert looks for a page with
	// that address, and a refresh or a sign-in comes back to it.
	let shownRoom: string | null = null;
	$effect(() => {
		const code = mode === 'online' ? online.roomCode : null;
		if (code === shownRoom) return;
		shownRoom = code;
		const url = code ? resolve('/rooms/[code]', { code }) : resolve('/play');
		void goto(url, { shallow: true, replace: true });
	});

	/** Rotate the camera to the given engine player's board side. */
	function rotateCameraTo(engineIdx: ViewerSeat) {
		if (engineIdx === null) return;
		const sides = activeSeatSides(activeController.setup);
		const side = sides[engineIdx] ?? engineIdx;
		cameraCommand = {
			view: 'edge',
			nonce: (cameraCommand?.nonce ?? 0) + 1,
			targetAzimuth: edgeAzimuthForSide(side)
		};
		activePreset = 'edge';
	}

	const activeController = new CardPicker(() => (mode === 'local' ? local : online));

	// Hotseat viewer rotation — only relevant locally. Online, the server
	// decides whose turn it is and the viewer is fixed to the client's seat.
	//
	// When auto-pass is on and the current player's only legal move is
	// Pass, skip the rotation: the turn is about to bounce to the next
	// player anyway, and a spin-per-forced-pass was disorienting. Let the
	// camera settle on whoever actually has a real decision to make.
	$effect(() => {
		if (mode !== 'local') return;
		const s = local.gameState;
		const setup = local.setup;
		if (!s || isGameOver(s)) return;
		const sides = activeSeatSides(setup);
		const humanEngineIdxs = sides
			.map((side, engineIdx) => (setup.seats[side].type === 'Human' ? engineIdx : -1))
			.filter((i) => i >= 0);
		if (humanEngineIdxs.length <= 1) return;
		const an = s.action_needed;
		if (an.type !== 'ChooseMove' && an.type !== 'ChooseCard') return;
		if (an.type === 'ChooseMove' && autoPass && onlyPassIsLegal(an.legal_moves)) return;
		if (humanEngineIdxs.includes(an.player) && an.player !== viewer) {
			viewer = an.player;
			handShown = false;
			rotateCameraTo(viewer);
			selectedPawn = null;
			pendingLeg1 = null;
		}
	});

	// Online: viewer is fixed to the player slot assigned by the server.
	$effect(() => {
		if (mode !== 'online') return;
		if (online.viewer !== null && online.viewer !== viewer) {
			viewer = online.viewer;
			rotateCameraTo(viewer);
			selectedPawn = null;
			pendingLeg1 = null;
		}
	});

	function onLocalGameStarted(v: ViewerSeat) {
		viewer = v;
		handShown = false;
		rotateCameraTo(viewer);
		selectedPawn = null;
		pendingLeg1 = null;
	}

	function onPickView(view: CameraView) {
		activePreset = view;
		cameraCommand = { view, nonce: (cameraCommand?.nonce ?? 0) + 1 };
	}

	function onCameraOrbit() {
		activePreset = null;
	}

	const viewerIsUp = $derived.by(() => {
		const an = activeController.gameState?.action_needed;
		return an !== undefined && an.type !== 'GameOver' && an.player === viewer;
	});

	const viewerCanMove = $derived.by(() => {
		const s = activeController.gameState;
		if (!s || activeController.stepping || activeController.gameOver || viewer === null) return false;
		const an = s.action_needed;
		return an.type === 'ChooseMove' && an.player === viewer;
	});

	const handCovered = $derived(
		mode === 'local' &&
			!handShown &&
			local.setup.seats.filter((s) => s.type === 'Human').length > 1
	);

	const canPass = $derived.by(() => {
		const s = activeController.gameState;
		if (!viewerCanMove || !s) return false;
		const an = s.action_needed as Extract<ActionNeeded, { type: 'ChooseMove' }>;
		return passIsLegal(an.legal_moves);
	});

	/** Auto-pass shouldn't throw away a turn on a mistaken tap. */
	const autoPassNow = $derived(autoPass && !activeController.wastesTurn);
	const confirmPlay = $derived.by(() => {
		const an = activeController.gameState?.action_needed;
		return (
			activeController.pickedIndex !== null &&
			an?.type === 'ChooseMove' &&
			onlyPassIsLegal(an.legal_moves) &&
			!autoPassNow
		);
	});

	const canStepBot = $derived.by(() => {
		if (mode === 'online') return false;
		if (local.stepping || local.gameOver || !local.gameState) return false;
		return local.gameState.action_needed.type !== 'GameOver' && !viewerIsUp;
	});

	async function onPassClick() {
		if (viewer === null) return;
		await activeController.passFor(viewer);
	}

	function onCancelSplit() {
		pendingLeg1 = null;
		selectedPawn = null;
	}

	function onNewGame() {
		if (mode === 'online') {
			void online.newGame();
		} else {
			localNewGameRequested = true;
		}
	}

	const showBoard = $derived.by(() => {
		if (mode === 'online') return online.gameState !== null && online.lobby?.phase !== 'lobby';
		return local.gameState !== null;
	});
</script>

{#snippet waitingNote()}
	{#if mode === 'local' && local.gameOver && !localHistory.saved && localHistory.waiting}
		<span class="waiting-history" role="status">
			This game is waiting to be added to your history. It will be sent when your account connects.
		</span>
	{/if}
{/snippet}

<div class="play">
	<div class="tabs">
		<button
			onclick={() => (mode = 'local')}
			class:active={mode === 'local'}
			aria-pressed={mode === 'local'}
		>
			Local
		</button>
		<button
			onclick={() => (mode = 'online')}
			class:active={mode === 'online'}
			aria-pressed={mode === 'online'}
		>
			Online
		</button>
		{#if mode === 'online' && online.gameOver && online.replayRef}
			<OnlineReplayButton replayRef={online.replayRef} baseUrl={online.baseUrl} />
		{:else if mode === 'online' && online.gameOver && online.review && online.geometry && online.viewer !== null}
			<button onclick={() => personalDialog?.showModal()}>View review</button>
			<dialog bind:this={personalDialog} aria-label="Your game review">
				<form method="dialog"><button>Close</button></form>
				<GameReview personal={{ seat: online.viewer, report: online.review }}
					geometry={online.geometry} seatSides={online.gameState?.seat_sides} />
			</dialog>
		{/if}
		{#if mode === 'local' && local.gameOver && local.finishedHistory}
			<button onclick={() => reviewing = true}>View replay & review</button>
		{/if}
		{#if mode === 'local' && local.gameOver && localHistory.saved}
			<a class="saved-history" href={localHistory.saved.url}>Saved to your history</a>
		{/if}
		{#if !narrow.current}
			{@render waitingNote()}
		{/if}
		{#if mode === 'online' && online.updating}
			<span class="updating" role="status">Updating… your move will be sent automatically</span>
		{/if}
	</div>

	{#if mode === 'online' && !showBoard}
		<OnlineLobby controller={online} initialRoom={linkedRoom} active={() => mode === 'online'} onConnected={() => { /* lobby shown until phase leaves 'lobby' */ }} />
	{:else if !showBoard}
		<!-- Local mode pre-game pane; the drawer lives in LocalPreGame and
		     also handles the mid-game "new game" reopen. -->
	{:else}
		<Hud
			skin={theme.skin}
			gameState={activeController.gameState}
			setup={activeController.setup}
			lastStep={activeController.lastStep}
			{viewer}
			{pendingLeg1}
			{lastAnnouncement}
		/>
		<PlayControls
			{canPass}
			canCancelSplit={pendingLeg1 !== null}
			stepping={activeController.stepping}
			gameOver={activeController.gameOver}
			{canStepBot}
			{autoStep}
			{autoPass}
			{preferSwap11}
			{activePreset}
			onPass={onPassClick}
			onCancelSplit={onCancelSplit}
			onStepBot={() => void local.stepBot()}
			onToggleAutoStep={() => (autoStep = !autoStep)}
			onToggleAutoPass={() => (autoPass = !autoPass)}
			onTogglePreferSwap11={() => (preferSwap11 = !preferSwap11)}
			onNewGame={onNewGame}
			{onPickView}
		/>
		<!-- Too long for the tab row on small screens; here it stays clear of
		     the controls. -->
		{#if narrow.current}
			{@render waitingNote()}
		{/if}
		<div class="board-area" class:flat={docked}>
			<InteractiveBoard
				bind:this={board}
				controller={activeController}
				{viewer}
				skin={theme.skin}
				{handCovered}
				{autoStep}
				autoPass={autoPassNow}
				{preferSwap11}
				{cameraCommand}
				{onCameraOrbit}
				onAnnouncement={(text) => (lastAnnouncement = text)}
				bind:pendingLeg1
				bind:selectedPawn
				bind:pendingTarget
				bind:cardChoices
			/>
			<div class="side">
				<ActiveTurnCard
					skin={theme.skin}
					gameState={activeController.gameState}
					setup={activeController.setup}
					{viewer}
					stepping={activeController.stepping}
					changeable={activeController.pickedIndex !== null}
					{confirmPlay}
					choosingPawn={pendingTarget !== null}
					choosingCard={cardChoices !== null}
					{pendingLeg1}
					{docked}
				/>
				<HandCards
					skin={theme.skin}
					gameState={activeController.handState}
					{viewer}
					busy={activeController.stepping}
					picked={activeController.pickedIndex}
					choices={cardChoices}
					{confirmPlay}
					covered={handCovered}
					{docked}
					onReveal={() => (handShown = true)}
					onChoose={(handIndex) => board?.chooseCard(handIndex)}
					onConfirm={onPassClick}
				/>
			</div>
		</div>
	{/if}
</div>

{#if mode === 'local'}
	<LocalPreGame
		controller={local}
		onGameStarted={onLocalGameStarted}
		newGameRequested={localNewGameRequested}
		onNewGameHandled={() => (localNewGameRequested = false)}
	/>
{/if}

{#if reviewing && mode === 'local' && local.finishedHistory}
	<ReplayDrawer history={local.finishedHistory} seatSides={activeSeatSides(local.setup)}
		privateGame={localHistory.saved?.privateGame} onClose={() => reviewing = false} />
{/if}

<style>
	dialog { max-width: min(90vw, 36rem); white-space: normal; }
	.play {
		display: flex;
		flex-direction: column;
		flex: 1;
		min-height: 0;
	}
	.board-area {
		position: relative;
		display: flex;
		flex: 1 1 0;
		min-height: 0;
	}
	/* The turn card docks above the board, or beside it when there's room. */
	.board-area.flat {
		flex-direction: column-reverse;
		gap: 0.5rem;
		min-height: min(100vw, 30rem);
	}
	.side {
		display: contents;
	}
	.flat .side {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
	@media (min-width: 60rem) {
		.board-area.flat {
			flex-direction: row-reverse;
		}
		.flat .side {
			width: 14rem;
		}
	}
	/* A phone on its side: a full-height board with the hand beside it. */
	@media (min-width: 641px) and (max-height: 500px) {
		.board-area.flat {
			flex: none;
			flex-direction: row-reverse;
			height: 100vh;
			height: 100dvh;
			min-height: 0;
		}
		.flat .side {
			width: 14rem;
			overflow-y: auto;
		}
	}
	@media (max-width: 640px) {
		/* A full-width board; the page scrolls if the hand needs more room. */
		.board-area.flat {
			flex: none;
		}
		.board-area.flat :global(.canvas-wrap) {
			flex: none;
			height: min(100vw, 30rem);
		}
	}
	@media (max-width: 900px) {
		.play:not(:has(.board-area)) {
			flex: 0 0 auto;
		}
	}
	.tabs {
		display: flex;
		gap: 0.25rem;
		padding: 0.35rem 1rem;
		background: rgba(0, 0, 0, 0.2);
		border-bottom: 1px solid rgba(255, 255, 255, 0.06);
	}
	.saved-history {
		align-self: center;
		margin-left: auto;
		font-size: 0.85rem;
		opacity: 0.8;
	}
	.waiting-history {
		align-self: center;
		padding: 0.35rem 1rem;
		font-size: 0.85rem;
		opacity: 0.8;
	}
	.tabs .waiting-history {
		margin-left: auto;
		padding: 0;
	}
	.updating {
		align-self: center;
		margin-left: auto;
		font-size: 0.85rem;
		opacity: 0.8;
	}
	:global(.app[data-skin='light']) .tabs {
		background: rgba(0, 0, 0, 0.04);
		border-bottom-color: rgba(0, 0, 0, 0.08);
	}
	.tabs button {
		background: transparent;
		color: inherit;
		border: 0;
		padding: 0.35rem 0.9rem;
		border-radius: 4px;
		font: inherit;
		cursor: pointer;
		opacity: 0.65;
	}
	.tabs button:hover:not(:disabled) {
		opacity: 1;
	}
	.tabs button.active {
		opacity: 1;
		background: rgba(246, 196, 84, 0.22);
	}
	.tabs button:disabled {
		opacity: 0.35;
		cursor: not-allowed;
	}
</style>
