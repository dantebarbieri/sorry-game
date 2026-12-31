<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ALL_GAMES_URL } from '#lib/links.ts';
	import { signedInPlayer } from '#lib/play/accounts.svelte.ts';
	import {
		cleanName,
		isPartyId,
		loadPartyToken,
		MAX_NAME_LENGTH,
		nameFromHash,
		partyProblem,
		savePartyToken,
		type PartyProblem
	} from '#lib/play/party.ts';
	import { DEFAULT_SERVER_URL, joinParty, partyInfo, spectateRoom } from '#lib/play/rest-client.ts';
	import {
		loadPlayerName,
		loadSession,
		savePlayerName,
		saveSession,
		type Session
	} from '#lib/play/session.ts';

	const ACCOUNT_WAIT_MS = 2000;

	/** Why the room sent us back here, if it did; only for the first try. */
	let sentBack = page.state.party;
	const partyId = (page.params.id ?? '').toLowerCase();

	let view = $state<'opening' | 'name' | 'problem'>('opening');
	let playerName = $state('');
	let problem = $state<PartyProblem | null>(null);
	let bearer: string | null = null;
	let left = false;

	onMount(() => void open());
	onDestroy(() => (left = true));

	async function open() {
		if (!isPartyId(partyId)) {
			problem = { message: "This link isn't valid. Ask for a new one.", canWatch: false };
			view = 'problem';
			return;
		}
		view = 'opening';
		const player = await signedInPlayer(DEFAULT_SERVER_URL, ACCOUNT_WAIT_MS);
		if (left) return;
		bearer = player?.bearer ?? null;
		playerName =
			cleanName(player?.name ?? '') ||
			cleanName(playerName) ||
			nameFromHash(page.url.hash) ||
			cleanName(loadPlayerName());
		const reason = sentBack;
		if (reason === 'failed') {
			sentBack = undefined;
			problem = { message: "Couldn't connect to the game.", canWatch: false };
			view = 'problem';
		} else if (!playerName) view = 'name';
		else if (reason === 'watch') await watch();
		else await join();
	}

	async function join() {
		await enter(async () => {
			const res = await joinParty(
				partyId,
				{
					player_name: playerName,
					session_token: loadPartyToken(partyId) ?? loadSession()?.token
				},
				DEFAULT_SERVER_URL,
				bearer
			);
			return {
				baseUrl: DEFAULT_SERVER_URL,
				code: res.room_code,
				token: res.session_token,
				role: 'player',
				index: res.player_index,
				account: bearer !== null
			};
		});
	}

	async function watch() {
		await enter(async () => {
			const { room_code } = await partyInfo(partyId, DEFAULT_SERVER_URL);
			const res = await spectateRoom(
				room_code,
				{ player_name: playerName },
				DEFAULT_SERVER_URL,
				bearer
			);
			return {
				baseUrl: DEFAULT_SERVER_URL,
				code: room_code,
				token: res.session_token,
				role: 'spectator',
				index: res.spectator_index
			};
		});
	}

	/** Save the session and hand over to the room page, which connects. */
	async function enter(getSession: () => Promise<Session>) {
		view = 'opening';
		const retried = sentBack !== undefined;
		sentBack = undefined;
		try {
			const session = await getSession();
			savePartyToken(partyId, session.token);
			savePlayerName(playerName);
			if (left) return;
			saveSession({ ...session, party: { id: partyId, name: playerName, retried } });
			await goto(resolve(`/play?room=${encodeURIComponent(session.code)}`), { replaceState: true });
		} catch (e) {
			problem = partyProblem(e);
			view = 'problem';
		}
	}

	function onNameSubmit(event: SubmitEvent) {
		event.preventDefault();
		playerName = cleanName(playerName);
		if (playerName) void join();
	}
</script>

<div class="party">
	{#if view === 'opening'}
		<p role="status">Opening the game…</p>
	{:else if view === 'name'}
		<form onsubmit={onNameSubmit}>
			<label>
				Your name
				<input
					type="text"
					bind:value={playerName}
					maxlength={MAX_NAME_LENGTH}
					autocomplete="nickname"
					required
				/>
			</label>
			<button class="primary" type="submit">Join</button>
		</form>
	{:else if problem}
		<p role="alert">{problem.message}</p>
		<div class="actions">
			{#if problem.canWatch}
				<button class="primary" type="button" onclick={watch}>Watch</button>
			{/if}
			<button type="button" onclick={open}>Try again</button>
			<a href={ALL_GAMES_URL}>All games</a>
		</div>
	{/if}
</div>

<style>
	.party {
		width: 100%;
		max-width: 24rem;
		margin: 0 auto;
		padding: 3rem 1rem;
		text-align: center;
	}
	form {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		text-align: left;
	}
	label {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
	}
	input {
		background: rgba(255, 255, 255, 0.06);
		color: inherit;
		border: 1px solid rgba(255, 255, 255, 0.12);
		border-radius: 4px;
		padding: 0.5rem 0.6rem;
		font: inherit;
	}
	:global(.app[data-skin='light']) input {
		background: rgba(0, 0, 0, 0.03);
		border-color: rgba(0, 0, 0, 0.12);
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		align-items: center;
		gap: 0.75rem;
	}
	button {
		background: transparent;
		color: inherit;
		border: 1px solid currentColor;
		padding: 0.5rem 1rem;
		border-radius: 4px;
		cursor: pointer;
		font: inherit;
	}
	button.primary {
		background: rgba(246, 196, 84, 0.25);
		border-color: rgba(246, 196, 84, 0.7);
		font-weight: 600;
	}
	.actions a {
		color: inherit;
	}
</style>
