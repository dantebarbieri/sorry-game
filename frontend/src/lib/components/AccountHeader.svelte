<script lang="ts">
	// Shared `<accounts-header>` widget (avatar/flag, name, guest or saved
	// status, Save account / Sign in, Sign out, Account settings), bound to
	// the app's one AccountsClient. Renders nothing while accounts are off.
	import { onMount } from 'svelte';
	import { registerAccountHeader, type AccountHeaderElement } from '@danteb/accounts-client/header';
	import { accounts, probeAccounts } from '#lib/play/accounts.svelte.ts';
	import { DEFAULT_SERVER_URL } from '#lib/play/rest-client.ts';

	// Define the element before it is ever created, so `client` hits the
	// element's setter rather than shadowing it. No-op during SSR.
	registerAccountHeader();

	let element = $state<AccountHeaderElement | null>(null);

	onMount(() => {
		// The online lobby re-probes if the player picks another server.
		if (!accounts.client) void probeAccounts(DEFAULT_SERVER_URL);
	});

	$effect(() => {
		if (element) element.client = accounts.client;
	});
</script>

{#if accounts.client}
	<accounts-header bind:this={element} class="account-header"></accounts-header>
{/if}

<style>
	.account-header {
		min-width: 0;
		max-width: 100%;
		color: inherit;
		--account-header-surface: rgba(255, 255, 255, 0.06);
		--account-header-accent: #f6c454;
	}

	:global(.app[data-skin='light']) .account-header {
		--account-header-surface: rgba(0, 0, 0, 0.05);
		--account-header-accent: #8a5a00;
	}
</style>
