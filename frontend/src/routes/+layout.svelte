<script lang="ts">
	import type { Snippet } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { boardView, type BoardViewMode } from '#lib/board/view-mode.svelte.ts';
	import { ALL_GAMES_URL } from '#lib/links.ts';
	import AccountHeader from '#lib/components/AccountHeader.svelte';
	import HistoryPrompt from '#lib/components/HistoryPrompt.svelte';
	import { accounts } from '#lib/play/accounts.svelte.ts';
	import { installLocalHistory, watchAccount } from '#lib/play/local-history.svelte.ts';
	import {
		createThemeStore,
		provideTheme,
		type ThemeMode,
		type ThemeStore
	} from '#lib/theme-context.svelte.ts';

	interface Props {
		children: Snippet;
	}

	const { children }: Props = $props();

	const theme: ThemeStore = provideTheme(createThemeStore());

	/** Shared replays are for everyone: that page doesn't ask who is looking. */
	const shared = $derived(page.route.id === '/shared/[token]');

	// Retry queued local-game history on load, sign-in, `online` and when
	// the tab becomes visible.
	$effect(() => (shared ? undefined : installLocalHistory()));
	$effect(() => {
		void accounts.client;
		if (shared) return;
		return watchAccount();
	});

	const navLinks = [
		{ route: '/', label: 'Home' },
		{ route: '/rules', label: 'Rules' },
		{ route: '/play', label: 'Play' },
		{ route: '/simulate', label: 'Simulate' }
	] as const;

	const themeOptions: { mode: ThemeMode; label: string }[] = [
		{ mode: 'light', label: 'Light' },
		{ mode: 'dark', label: 'Dark' },
		{ mode: 'auto', label: 'Auto' }
	];

	const boardOptions: { mode: BoardViewMode; label: string; title: string }[] = [
		{ mode: '2d', label: '2D', title: 'Flat board, easiest to read' },
		{ mode: '3d', label: '3D', title: '3D board with a movable camera; needs a fast device' }
	];

	/** Route ids don't include the base path. */
	function isActive(route: string): boolean {
		return page.route.id === route;
	}
</script>

<svelte:head>
	<title>Sorry!</title>
</svelte:head>

<div class="app" data-skin={theme.skin.id}>
	<header class="nav">
		<a class="brand" href={resolve('/')}>Sorry!</a>
		<nav aria-label="Primary">
			{#each navLinks as link (link.route)}
				<a
					href={resolve(link.route)}
					class:active={isActive(link.route)}
					aria-current={isActive(link.route) ? 'page' : undefined}
				>
					{link.label}
				</a>
			{/each}
			<a href={ALL_GAMES_URL}>All games</a>
		</nav>
		<div class="skin-segmented" role="group" aria-label="Board view">
			{#each boardOptions as opt (opt.mode)}
				<button
					type="button"
					class="skin-option"
					aria-pressed={boardView.mode === opt.mode}
					onclick={() => boardView.setMode(opt.mode)}
					title={opt.title}
				>
					{opt.label}
				</button>
			{/each}
		</div>
		<div class="skin-segmented" role="group" aria-label="Theme">
			{#each themeOptions as opt (opt.mode)}
				<button
					type="button"
					class="skin-option"
					aria-pressed={theme.mode === opt.mode}
					onclick={() => theme.setMode(opt.mode)}
					title={opt.mode === 'auto' ? 'Follow system preference' : `Use ${opt.label.toLowerCase()} skin`}
				>
					{opt.label}
				</button>
			{/each}
		</div>
		{#if !shared}
			<AccountHeader />
			<HistoryPrompt />
		{/if}
	</header>

	<main>
		{@render children()}
	</main>
</div>

<style>
	:global(html, body) {
		margin: 0;
		padding: 0;
		background: #0e141c;
		color: #e8ecf2;
		font-family: system-ui, -apple-system, 'Segoe UI', sans-serif;
	}

	/* The share dialog (`ShareReplay.svelte`) is outside `.app`. */
	:global(:root) {
		--share-surface: #141c28;
		--share-text: #e8ecf2;
		--share-muted: #a9b3c2;
		--share-line: #66758c;
		--share-accent: #f6c454;
		--share-on-accent: #1b1710;
		--share-error: #ffacb4;
	}
	:global(:root:has(.app[data-skin='light'])) {
		--share-surface: #faf4e0;
		--share-text: #23201a;
		--share-muted: #5f5848;
		--share-line: #857c65;
		--share-accent: #8a5a00;
		--share-on-accent: #fff;
		--share-error: #a52735;
	}

	:global(*) {
		box-sizing: border-box;
	}

	:global(:focus-visible) {
		outline: 2px solid #f6c454;
		outline-offset: 2px;
		border-radius: 2px;
	}

	.app {
		min-height: 100vh;
		display: flex;
		flex-direction: column;
	}

	.app[data-skin='light'] {
		background: #f4efde;
		color: #23201a;
	}

	.nav {
		position: sticky;
		top: 0;
		z-index: 50;
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.5rem 1rem;
		padding: 0.65rem 1.25rem;
		background: rgba(14, 20, 28, 0.88);
		backdrop-filter: blur(8px);
		border-bottom: 1px solid rgba(255, 255, 255, 0.08);
	}

	.app[data-skin='light'] .nav {
		background: rgba(244, 239, 222, 0.88);
		border-bottom-color: rgba(0, 0, 0, 0.08);
	}

	.brand {
		font-weight: 700;
		font-size: 1.1rem;
		letter-spacing: 0.02em;
		color: inherit;
		text-decoration: none;
	}

	.nav nav {
		display: flex;
		flex-wrap: wrap;
		gap: 0.25rem;
		flex: 1;
	}

	/* The header can wrap here and get tall; let it scroll away. */
	@media (max-width: 900px) {
		.nav {
			position: static;
		}
	}
	@media (max-width: 640px) {
		.nav {
			gap: 0.5rem;
			padding: 0.5rem 0.75rem;
		}
		.brand {
			flex: 1;
		}
		/* Links get their own row, below the name and switches. */
		.nav nav {
			order: 1;
			flex-basis: 100%;
		}
		.nav nav a {
			padding: 0.3rem 0.5rem;
		}
		.nav :global(.account-header) {
			order: 2;
			flex-basis: 100%;
		}
	}

	.nav nav a {
		color: inherit;
		text-decoration: none;
		padding: 0.35rem 0.7rem;
		border-radius: 6px;
		font-size: 0.95rem;
		opacity: 0.75;
	}

	.nav nav a:hover {
		opacity: 1;
		background: rgba(255, 255, 255, 0.06);
	}

	.app[data-skin='light'] .nav nav a:hover {
		background: rgba(0, 0, 0, 0.06);
	}

	.nav nav a.active {
		opacity: 1;
		background: rgba(246, 196, 84, 0.18);
	}

	.skin-segmented {
		display: inline-flex;
		border: 1px solid currentColor;
		border-radius: 6px;
		overflow: hidden;
		opacity: 0.75;
	}

	.skin-option {
		background: transparent;
		color: inherit;
		border: 0;
		padding: 0.3rem 0.6rem;
		font: inherit;
		font-size: 0.85rem;
		cursor: pointer;
		border-right: 1px solid currentColor;
	}

	.skin-option:last-child {
		border-right: 0;
	}

	.skin-option:hover {
		background: rgba(255, 255, 255, 0.08);
	}

	.app[data-skin='light'] .skin-option:hover {
		background: rgba(0, 0, 0, 0.06);
	}

	.skin-option[aria-pressed='true'] {
		background: rgba(246, 196, 84, 0.22);
		font-weight: 600;
	}

	main {
		flex: 1;
		display: flex;
		flex-direction: column;
	}
</style>
