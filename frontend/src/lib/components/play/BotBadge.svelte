<script lang="ts" module>
	/** Closes the bubble that's open now; only one is at a time. */
	let closeOpen: (() => void) | null = null;
</script>

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { bubblePosition } from '#lib/play/bubble-position.ts';
	import { HoverIntent } from '#lib/play/hover-intent.ts';
	import { loadStrategyInfo, strategyInfo } from '#lib/play/strategy-info.svelte.ts';

	interface Props {
		name: string;
		strategy: string;
		/** The bot is finishing for a person who left; `name` is theirs. */
		takenOver?: boolean;
	}

	const { name, strategy, takenOver = false }: Props = $props();

	/** Time to move the mouse from the badge to the bubble. */
	const HOVER_GRACE_MS = 150;

	const id = $props.id();
	const info = $derived(strategyInfo(strategy));
	const label = $derived(
		takenOver ? `A bot is playing for ${name}: ${strategy}` : `${name} is a bot: ${strategy}`
	);

	/** `hover` goes away with the mouse; `pinned` stays until dismissed. */
	let open = $state<'hover' | 'pinned' | null>(null);
	let button = $state<HTMLButtonElement>();
	let pill = $state<HTMLElement>();
	let bubble = $state<HTMLElement>();
	let leaveTimer: ReturnType<typeof setTimeout> | undefined;
	const hover = new HoverIntent();

	onMount(() => void loadStrategyInfo());

	function close() {
		clearTimeout(leaveTimer);
		hover.closed();
		open = null;
	}

	function onClick() {
		if (open === 'pinned') return close();
		clearTimeout(leaveTimer);
		open = 'pinned';
	}

	function onEnter(e: PointerEvent) {
		hover.entered();
		if (e.pointerType === 'mouse') clearTimeout(leaveTimer);
	}

	function onMove(e: PointerEvent) {
		if (hover.opens(e)) open ??= 'hover';
	}

	function onLeave(e: PointerEvent) {
		if (e.pointerType !== 'mouse' || open !== 'hover') return;
		clearTimeout(leaveTimer);
		leaveTimer = setTimeout(close, HOVER_GRACE_MS);
	}

	function onFocusOut(e: FocusEvent) {
		if (e.relatedTarget) close();
	}

	const isOpen = $derived(open !== null);

	$effect(() => {
		if (!isOpen) return;
		untrack(() => closeOpen?.());
		closeOpen = close;

		const onPointerDown = (e: PointerEvent) => {
			const target = e.target as Node;
			if (!button?.contains(target) && !bubble?.contains(target)) close();
		};
		// Runs before other Escape handlers, so only the bubble closes.
		const onKeyDown = (e: KeyboardEvent) => {
			if (e.key !== 'Escape') return;
			e.preventDefault();
			e.stopImmediatePropagation();
			close();
		};
		const onScroll = (e: Event) => {
			if (button && (e.target as Node).contains(button)) close();
		};
		window.addEventListener('pointerdown', onPointerDown, true);
		window.addEventListener('keydown', onKeyDown, true);
		window.addEventListener('scroll', onScroll, true);
		return () => {
			clearTimeout(leaveTimer);
			if (closeOpen === close) closeOpen = null;
			window.removeEventListener('pointerdown', onPointerDown, true);
			window.removeEventListener('keydown', onKeyDown, true);
			window.removeEventListener('scroll', onScroll, true);
		};
	});

	/** Show the bubble above everything else, next to the badge. It lives
	 *  outside the turn card so opening it doesn't read the card out again. */
	function float(node: HTMLElement) {
		untrack(() => button)?.closest('.app')?.append(node);
		node.showPopover?.();
		let frame = 0;
		const place = () => {
			const anchor = untrack(() => pill)?.getBoundingClientRect();
			if (!anchor?.width) return close();
			const { left, top } = bubblePosition(
				anchor,
				{ width: node.offsetWidth, height: node.offsetHeight },
				{ width: document.documentElement.clientWidth, height: window.innerHeight }
			);
			node.style.left = `${left}px`;
			node.style.top = `${top}px`;
			frame = requestAnimationFrame(place);
		};
		place();
		return () => {
			cancelAnimationFrame(frame);
			node.remove();
		};
	}
</script>

<button
	class="bot-badge"
	type="button"
	bind:this={button}
	aria-label={label}
	aria-expanded={isOpen}
	aria-controls={isOpen ? id : undefined}
	aria-describedby={isOpen ? id : undefined}
	onclick={onClick}
	onpointerenter={onEnter}
	onpointermove={onMove}
	onpointerleave={onLeave}
	onfocusout={onFocusOut}
>
	<span class="pill" bind:this={pill}>Bot</span>
</button>

{#if isOpen}
	<div
		class="bot-bubble"
		{id}
		popover="manual"
		role="tooltip"
		bind:this={bubble}
		{@attach float}
		onpointerenter={onEnter}
		onpointerleave={onLeave}
	>
		<strong>{strategy}</strong>
		{#if info?.summary}
			<p>{info.summary}</p>
			<p class="level">Complexity: {info.complexity}</p>
		{/if}
		{#if takenOver}
			<p>Playing for {name}, who left.</p>
		{/if}
	</div>
{/if}

<style>
	.bot-badge {
		flex: 0 0 auto;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 24px;
		min-height: 24px;
		padding: 0;
		border: 0;
		background: transparent;
		color: inherit;
		font: inherit;
		vertical-align: middle;
		cursor: pointer;
		pointer-events: auto;
		touch-action: manipulation;
		-webkit-tap-highlight-color: transparent;
	}
	@media (any-pointer: coarse) {
		.bot-badge {
			min-width: 44px;
			min-height: 44px;
		}
	}
	.pill {
		padding: 0.1rem 0.35rem;
		border: 1px solid currentColor;
		border-radius: 999px;
		font-size: 0.7rem;
		font-weight: 600;
		line-height: 1.2;
		letter-spacing: 0.02em;
	}
	.bot-badge:hover .pill,
	.bot-badge[aria-expanded='true'] .pill {
		background: rgba(246, 196, 84, 0.3);
	}

	.bot-bubble {
		position: fixed;
		inset: auto;
		z-index: 60;
		width: max-content;
		max-width: min(17rem, calc(100vw - 16px));
		max-height: calc(100vh - 16px);
		margin: 0;
		padding: 0.6rem 0.75rem;
		overflow: auto;
		overflow-wrap: anywhere;
		border: 1px solid rgba(255, 255, 255, 0.3);
		border-radius: 8px;
		background: #1d2838;
		color: #e8ecf2;
		box-shadow: 0 6px 18px rgba(0, 0, 0, 0.35);
		font-size: 0.85rem;
		line-height: 1.4;
		text-align: left;
	}
	:global(.app[data-skin='light']) .bot-bubble {
		border-color: rgba(0, 0, 0, 0.35);
		background: #fffaf0;
		color: #23201a;
	}
	.bot-bubble p {
		margin: 0.25rem 0 0;
	}
	.bot-bubble .level {
		font-size: 0.8rem;
	}
</style>
