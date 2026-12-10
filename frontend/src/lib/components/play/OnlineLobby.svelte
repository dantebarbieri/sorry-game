<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import {
		createRoom,
		joinRoom,
		spectateRoom,
		meta,
		myRooms,
		DEFAULT_SERVER_URL,
		type MyRoom,
		type CreateRoomResponse,
		type JoinRoomResponse,
		type SpectateRoomResponse
	} from '#lib/play/rest-client.ts';
	import type { OnlineController, OnlineRole } from '#lib/play/online-controller.svelte.ts';
	import { PLAYER_NAMES } from '#lib/play/types.ts';
	import { useTheme } from '#lib/theme-context.svelte.ts';
	import OnlineReplayButton from './OnlineReplayButton.svelte';
	import { AccountChip, SignInDialog } from '@danteb/accounts-svelte';
	import type { AccountState } from '@danteb/accounts-client';
	import { accounts, configureAccounts, gameToken } from '#lib/play/accounts.svelte.ts';

	interface Props {
		controller: OnlineController;
		/** Room from a `/rooms/{code}` link; joined once signed in. */
		initialRoom?: string | null;
		/** Emitted once we have a session and the WS is connected. */
		onConnected: () => void;
	}

	const { controller, initialRoom = null, onConnected }: Props = $props();

	const theme = useTheme();

	const SESSION_KEY = 'sorry:online-session';
	type Session = {
		baseUrl: string;
		code: string;
		token: string;
		role: OnlineRole;
		/** Seat index for players, spectator index for spectators. */
		index: number;
	};

	let mode = $state<'landing' | 'creating' | 'joining' | 'spectating' | 'connected'>('landing');
	let baseUrl = $state(DEFAULT_SERVER_URL);
	let playerName = $state('');
	let numPlayers = $state(4);
	let rulesChoice = $state('Standard');
	let roomCode = $state('');
	let error = $state<string | null>(null);
	let signInOpen = $state(false);
	let account = $state<AccountState | null>(null);
	let resumable = $state<MyRoom[]>([]);

	// Accounts are enabled only when the server advertises them in /api/meta.
	async function probeAccounts(base: string) {
		try {
			configureAccounts((await meta(base)).accounts);
		} catch {
			configureAccounts(null);
		}
	}

	$effect(() => {
		const c = accounts.client;
		if (!c) {
			account = null;
			return;
		}
		account = c.getState();
		return c.subscribe(() => (account = c.getState()));
	});

	const signedIn = $derived(account?.account ?? null);

	// Matchmaking (design §10.2): queue with accounts, accept the proposal,
	// then join the room the game server reserved for us.
	type QueueState = 'idle' | 'searching' | 'proposed' | 'joining';
	let queueState = $state<QueueState>('idle');
	let pendingRoom = $state<string | null>(null);

	$effect(() => {
		const c = accounts.client;
		if (!c) return;
		return c.onEvent((event) => {
			const data = (event.data ?? {}) as { request_id?: string; room_code?: string };
			if (event.type === 'match_proposed' && queueState === 'searching' && data.request_id) {
				queueState = 'proposed';
				c.api(`/v1/matchmaking/requests/${encodeURIComponent(data.request_id)}/accept`, {
					method: 'POST'
				}).catch((e) => {
					error = e instanceof Error ? e.message : String(e);
					queueState = 'searching';
				});
			} else if (event.type === 'match_found' && data.room_code && queueState !== 'idle') {
				queueState = 'joining';
				pendingRoom = data.room_code;
			} else if (event.type === 'match_expired' && queueState === 'proposed') {
				// Someone didn't accept; accounts puts the rest back in the queue.
				queueState = 'searching';
			}
		});
	});

	// Join a reserved room (matchmaking or a `/rooms/{code}` link) once signed in.
	$effect(() => {
		const code = pendingRoom;
		if (!code || !signedIn || mode !== 'landing') return;
		untrack(() => {
			pendingRoom = null;
			if (!playerName.trim()) playerName = signedIn.name;
			void doJoin(code).finally(() => (queueState = 'idle'));
		});
	});

	async function enqueue(rated: boolean) {
		const c = accounts.client;
		const info = accounts.info;
		if (!c || !info) return;
		error = null;
		queueState = 'searching';
		try {
			await c.api('/v1/matchmaking/queue', {
				method: 'POST',
				body: JSON.stringify({
					game: 'sorry',
					variant: info.variant,
					pool: rated ? info.rated_pool : info.casual_pool,
					rated,
					rules_version: info.rules_version
				})
			});
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			queueState = 'idle';
		}
	}

	async function leaveQueue() {
		queueState = 'idle';
		try {
			await accounts.client?.api('/v1/matchmaking/queue', { method: 'DELETE' });
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		}
	}

	$effect(() => {
		const name = signedIn?.name;
		if (name) untrack(() => !playerName.trim() && (playerName = name));
	});

	// Rooms where this account already holds a seat (e.g. after switching
	// devices or losing the tab).
	$effect(() => {
		const id = signedIn?.id;
		const base = baseUrl;
		if (!id || mode !== 'landing') {
			resumable = [];
			return;
		}
		void gameToken().then(async (bearer) => {
			if (!bearer) return;
			try {
				resumable = await myRooms(bearer, base);
			} catch {
				resumable = [];
			}
		});
	});

	onMount(async () => {
		void probeAccounts(baseUrl);
		const stored = loadSession();
		if (initialRoom && stored?.code !== initialRoom) {
			roomCode = initialRoom;
			pendingRoom = initialRoom;
			return;
		}
		if (stored) {
			await controller.connect(
				stored.baseUrl,
				stored.code,
				stored.token,
				stored.index,
				stored.role
			);
			mode = 'connected';
			onConnected();
		}
	});

	function loadSession(): Session | null {
		if (typeof sessionStorage === 'undefined') return null;
		const raw = sessionStorage.getItem(SESSION_KEY);
		if (!raw) return null;
		try {
			const parsed = JSON.parse(raw) as Partial<Session> & { playerIndex?: number };
			// Back-compat: previous versions stored { playerIndex } without role.
			if (!parsed.role) {
				return {
					baseUrl: parsed.baseUrl ?? DEFAULT_SERVER_URL,
					code: parsed.code ?? '',
					token: parsed.token ?? '',
					role: 'player',
					index: parsed.playerIndex ?? parsed.index ?? 0
				};
			}
			return parsed as Session;
		} catch {
			return null;
		}
	}

	function saveSession(session: Session) {
		if (typeof sessionStorage === 'undefined') return;
		sessionStorage.setItem(SESSION_KEY, JSON.stringify(session));
	}

	function clearSession() {
		if (typeof sessionStorage === 'undefined') return;
		sessionStorage.removeItem(SESSION_KEY);
	}

	async function doCreate() {
		if (!playerName.trim()) {
			error = 'Enter a name';
			return;
		}
		error = null;
		mode = 'creating';
		try {
			const res: CreateRoomResponse = await createRoom(
				{ player_name: playerName.trim(), num_players: numPlayers, rules: rulesChoice },
				baseUrl,
				await gameToken()
			);
			const session: Session = {
				baseUrl,
				code: res.room_code,
				token: res.session_token,
				role: 'player',
				index: res.player_index
			};
			saveSession(session);
			await controller.connect(baseUrl, res.room_code, res.session_token, res.player_index, 'player');
			mode = 'connected';
			onConnected();
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			mode = 'landing';
		}
	}

	async function doJoin(codeOverride?: string) {
		const rawCode = codeOverride ?? roomCode;
		if (!playerName.trim() || !rawCode.trim()) {
			error = 'Enter name and room code';
			return;
		}
		error = null;
		mode = 'joining';
		try {
			const code = rawCode.trim().toUpperCase();
			const res: JoinRoomResponse = await joinRoom(
				code,
				{ player_name: playerName.trim() },
				baseUrl,
				await gameToken()
			);
			const session: Session = {
				baseUrl,
				code,
				token: res.session_token,
				role: 'player',
				index: res.player_index
			};
			saveSession(session);
			await controller.connect(baseUrl, code, res.session_token, res.player_index, 'player');
			mode = 'connected';
			onConnected();
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			mode = 'landing';
		}
	}

	async function doSpectate() {
		if (!playerName.trim() || !roomCode.trim()) {
			error = 'Enter name and room code';
			return;
		}
		error = null;
		mode = 'spectating';
		try {
			const code = roomCode.trim().toUpperCase();
			const res: SpectateRoomResponse = await spectateRoom(
				code,
				{ player_name: playerName.trim() },
				baseUrl,
				await gameToken()
			);
			const session: Session = {
				baseUrl,
				code,
				token: res.session_token,
				role: 'spectator',
				index: res.spectator_index
			};
			saveSession(session);
			await controller.connect(baseUrl, code, res.session_token, res.spectator_index, 'spectator');
			mode = 'connected';
			onConnected();
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
			mode = 'landing';
		}
	}

	function disconnect() {
		clearSession();
		controller.disconnect();
		mode = 'landing';
	}

	function copyCode() {
		const code = controller.lobby?.room_code;
		if (code) void navigator.clipboard?.writeText(code);
	}

	function onBecomeSpectator() {
		controller.becomeSpectator();
		// Rewrite session so a reload comes back as a spectator.
		const lobby = controller.lobby;
		const stored = loadSession();
		if (stored && lobby) {
			saveSession({ ...stored, role: 'spectator', index: lobby.spectators.length });
		}
	}

	function onTakeSlot(slot: number) {
		controller.takeSlot(slot);
		// For seated players this doesn't change role; the server will
		// reply with an updated RoomState. Update stored seat index so a
		// reload targets the correct slot.
		const stored = loadSession();
		if (stored && stored.role === 'player') {
			saveSession({ ...stored, index: slot });
		}
	}

	const lobby = $derived(controller.lobby);
	const isHost = $derived(
		lobby !== null && controller.role === 'player' && controller.viewer === lobby.creator
	);
	const phase = $derived(lobby?.phase ?? 'unknown');
	const isSpectator = $derived(controller.role === 'spectator');
	const mySeat = $derived(controller.role === 'player' ? controller.viewer : null);
	// Matchmaking rooms are server-run: seats are reserved and the game starts itself.
	const queued = $derived(!!lobby?.queue);
</script>

{#if mode !== 'connected'}
	<div class="landing">
		<div class="title-row">
			<h2>Online play</h2>
			{#if accounts.client}
				<AccountChip client={accounts.client} onSignIn={() => (signInOpen = true)} />
				<SignInDialog client={accounts.client} bind:open={signInOpen} />
			{/if}
		</div>
		<p class="hint">
			Create or join a room served by a local <code>sorry-server</code> (default:
			<code>{DEFAULT_SERVER_URL}</code>).
		</p>
		<label>
			Server URL
			<input
				type="text"
				bind:value={baseUrl}
				placeholder="http://localhost:3030"
				onchange={() => probeAccounts(baseUrl)}
			/>
		</label>
		<label>
			Your name
			<input type="text" bind:value={playerName} placeholder="Name" />
		</label>

		<div class="three-col">
			<fieldset>
				<legend>Create a room</legend>
				<label>
					Players
					<select bind:value={numPlayers}>
						<option value={2}>2</option>
						<option value={3}>3</option>
						<option value={4}>4</option>
					</select>
				</label>
				<label>
					Rules
					<select bind:value={rulesChoice}>
						<option value="Standard">Standard</option>
						<option value="PlayOut">PlayOut</option>
					</select>
				</label>
				<button class="primary" onclick={doCreate} disabled={mode !== 'landing'}>Create</button>
			</fieldset>

			<fieldset>
				<legend>Join a room</legend>
				<label>
					Room code
					<input
						type="text"
						bind:value={roomCode}
						placeholder="e.g. A1B2C"
						maxlength="12"
						style:text-transform="uppercase"
					/>
				</label>
				<button class="primary" onclick={() => doJoin()} disabled={mode !== 'landing'}>Join</button>
			</fieldset>

			<fieldset>
				<legend>Spectate</legend>
				<p class="hint">Watch any room — no seat required.</p>
				<button class="primary" onclick={doSpectate} disabled={mode !== 'landing'}>
					Spectate
				</button>
			</fieldset>
		</div>

		{#if accounts.client && accounts.info && signedIn}
			<fieldset>
				<legend>Find a match</legend>
				{#if queueState === 'idle'}
					<p class="hint">4-player Play Out against other players, filled with bots.</p>
					<div class="resume-row">
						<button
							class="primary"
							onclick={() => enqueue(true)}
							disabled={mode !== 'landing' || signedIn.kind !== 'full'}
							title={signedIn.kind === 'full' ? '' : 'Rated play needs a full account'}
						>
							Rated
						</button>
						<button onclick={() => enqueue(false)} disabled={mode !== 'landing'}>Casual</button>
					</div>
				{:else}
					<p class="hint">
						{queueState === 'searching'
							? 'Searching for players…'
							: queueState === 'proposed'
								? 'Match found — accepting…'
								: 'Joining room…'}
					</p>
					{#if queueState !== 'joining'}
						<button onclick={leaveQueue}>Cancel</button>
					{/if}
				{/if}
			</fieldset>
		{/if}

		{#if resumable.length > 0}
			<fieldset>
				<legend>Your rooms</legend>
				{#each resumable as r (r.room_code)}
					<div class="resume-row">
						<code>{r.room_code}</code>
						<span class="hint">{r.phase} · {PLAYER_NAMES[r.player_index] ?? `P${r.player_index}`}</span>
						<button onclick={() => doJoin(r.room_code)} disabled={mode !== 'landing'}>Rejoin</button>
					</div>
				{/each}
			</fieldset>
		{/if}

		{#if error}
			<p class="err">{error}</p>
		{/if}
	</div>
{:else if lobby}
	<div class="lobby">
		<header>
			<div>
				<button class="room-code" onclick={copyCode} title="Click to copy room code" type="button">
					{lobby.room_code}
				</button>
				<span class="phase">{phase}</span>
				{#if lobby.ledger === 'rated'}
					<span class="badge-rated" title="Reported to {accounts.info?.rated_pool ?? 'ratings'}">Rated</span>
				{:else if lobby.ledger === 'casual'}
					<span class="badge-casual" title="Recorded to your account history">Casual</span>
				{/if}
			</div>
			<div class="lobby-actions">
				{#if lobby.queue && phase === 'lobby'}
					<span class="badge-casual" title="Seats are reserved; the game starts when everyone joins">
						Matchmaking · {lobby.queue}
					</span>
				{/if}
				{#if isSpectator}
					<span class="badge-spec" title="You are spectating">Spectating</span>
				{/if}
				{#if isHost && !queued && phase === 'lobby'}
					<button class="primary" onclick={() => controller.startGame()}>Start game</button>
				{/if}
				{#if !isSpectator && !queued && phase === 'lobby' && mySeat !== null}
					<button onclick={onBecomeSpectator}>Become spectator</button>
				{/if}
				{#if phase === 'post-game'}
					<button class="primary" onclick={() => controller.newGame()}>Play again</button>
					<button onclick={() => controller.returnToLobby()}>Back to lobby</button>
				{/if}
				{#if lobby.last_replay_ref}
					<OnlineReplayButton replayRef={lobby.last_replay_ref} baseUrl={controller.baseUrl} />
				{/if}
				<button onclick={disconnect}>Leave</button>
			</div>
		</header>

		{#if accounts.client && isHost && !queued && phase === 'lobby'}
			<label class="rated-toggle">
				<span>
					<input
						type="checkbox"
						checked={lobby.rated ?? false}
						onchange={(e) => controller.setRated((e.currentTarget as HTMLInputElement).checked)}
					/>
					Rated game
				</span>
				<span class="hint">
					Play Out rules, 4 seats, a turn timer, and you (signed in, not a guest) against bots.
				</span>
			</label>
		{/if}

		<section class="slots">
			{#each lobby.players as player (player.slot)}
				<div class="slot" class:you={player.slot === mySeat}>
					<span
						class="dot"
						style:background={theme.skin.palette.players[player.slot]}
						aria-hidden="true"
					></span>
					<span class="seat">{PLAYER_NAMES[player.slot] ?? `P${player.slot}`}</span>
					<span class="name">{player.name}</span>
					<span class="type">
						{#if player.player_type.kind === 'Human'}
							Human{#if !player.connected} · <em>disconnected</em>{/if}
						{:else if player.player_type.kind === 'Bot'}
							Bot · {player.player_type.strategy}
						{:else}
							<em>Empty</em>
						{/if}
					</span>
					{#if phase === 'lobby' && !queued && player.player_type.kind !== 'Human' && player.slot !== mySeat}
						<button class="take" onclick={() => onTakeSlot(player.slot)}>
							Take this color
						</button>
					{/if}
					{#if isHost && !queued && phase === 'lobby' && player.slot !== mySeat}
						<select
							class="type-picker"
							value={player.player_type.kind === 'Bot' ? `Bot:${player.player_type.strategy}` : player.player_type.kind}
							onchange={(e) => {
								const val = (e.currentTarget as HTMLSelectElement).value;
								if (val === 'Human') {
									controller.configureSlot(player.slot, JSON.stringify({ kind: 'Human' }));
								} else if (val === 'Empty') {
									controller.configureSlot(player.slot, JSON.stringify({ kind: 'Empty' }));
								} else if (val.startsWith('Bot:')) {
									const strat = val.slice('Bot:'.length);
									controller.configureSlot(
										player.slot,
										JSON.stringify({ kind: 'Bot', strategy: strat })
									);
								}
							}}
						>
							<option value="Human">Human (open seat)</option>
							<option value="Empty">Empty</option>
							{#each lobby.available_strategies as s (s)}
								<option value={'Bot:' + s}>Bot · {s}</option>
							{/each}
						</select>
						{#if player.player_type.kind === 'Human'}
							<button onclick={() => controller.kickPlayer(player.slot)} class="kick">
								Kick
							</button>
						{/if}
					{/if}
				</div>
			{/each}
		</section>

		<section class="spectators">
			<h3>
				Spectators
				<span class="count">{lobby.spectators.length}</span>
			</h3>
			{#if lobby.spectators.length === 0}
				<p class="hint">No spectators yet.</p>
			{:else}
				<ul>
					{#each lobby.spectators as spec (spec.idx)}
						<li class:you={isSpectator && spec.idx === controller.viewer}>
							<span class="name">{spec.name || 'Anonymous'}</span>
							{#if !spec.connected}<em class="dim">disconnected</em>{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		{#if controller.updating}
			<p class="connecting" role="status">Updating… starting automatically in a moment</p>
		{/if}
		{#if controller.error}
			<p class="err">{controller.error}</p>
		{/if}
	</div>
{:else}
	<p class="connecting">Connecting…</p>
{/if}

<style>
	.landing {
		max-width: 36rem;
		margin: 0 auto;
		padding: 1.5rem 1rem;
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}
	.landing h2 {
		margin: 0;
	}
	.hint {
		font-size: 0.85rem;
		opacity: 0.7;
		margin: 0 0 0.25rem;
	}
	label {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		font-size: 0.8rem;
	}
	input,
	select {
		background: rgba(255, 255, 255, 0.06);
		color: inherit;
		border: 1px solid rgba(255, 255, 255, 0.12);
		border-radius: 4px;
		padding: 0.35rem 0.5rem;
		font: inherit;
	}
	:global(.app[data-skin='light']) input,
	:global(.app[data-skin='light']) select {
		background: rgba(0, 0, 0, 0.03);
		border-color: rgba(0, 0, 0, 0.12);
	}
	.three-col {
		display: grid;
		grid-template-columns: 1fr 1fr 1fr;
		gap: 1rem;
	}
	@media (max-width: 40rem) {
		.three-col {
			grid-template-columns: 1fr;
		}
	}
	fieldset {
		border: 1px solid rgba(255, 255, 255, 0.12);
		border-radius: 6px;
		padding: 0.75rem;
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
	:global(.app[data-skin='light']) fieldset {
		border-color: rgba(0, 0, 0, 0.12);
	}
	legend {
		font-size: 0.78rem;
		text-transform: uppercase;
		letter-spacing: 0.06em;
		opacity: 0.75;
		padding: 0 0.35rem;
	}
	button {
		background: transparent;
		color: inherit;
		border: 1px solid currentColor;
		padding: 0.35rem 0.8rem;
		border-radius: 4px;
		cursor: pointer;
		font: inherit;
		opacity: 0.8;
	}
	button:hover:not(:disabled) {
		opacity: 1;
	}
	button.primary {
		background: rgba(246, 196, 84, 0.25);
		border-color: rgba(246, 196, 84, 0.7);
		font-weight: 600;
	}
	button.kick {
		font-size: 0.75rem;
		padding: 0.2rem 0.5rem;
	}
	button.take {
		font-size: 0.75rem;
		padding: 0.2rem 0.5rem;
		background: rgba(246, 196, 84, 0.12);
		border-color: rgba(246, 196, 84, 0.5);
	}
	.title-row {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 1rem;
		flex-wrap: wrap;
	}
	.resume-row {
		display: flex;
		align-items: center;
		gap: 0.75rem;
	}
	.rated-toggle {
		flex-direction: column;
		gap: 0.15rem;
		font-size: 0.9rem;
	}
	.badge-rated,
	.badge-casual {
		font-size: 0.7rem;
		margin-left: 0.5rem;
		padding: 0.1rem 0.45rem;
		border-radius: 4px;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		border: 1px solid currentColor;
	}
	.badge-rated {
		background: rgba(246, 196, 84, 0.25);
	}
	.badge-casual {
		opacity: 0.7;
	}
	.badge-spec {
		font-size: 0.75rem;
		padding: 0.2rem 0.5rem;
		border-radius: 4px;
		background: rgba(120, 180, 255, 0.18);
		border: 1px solid rgba(120, 180, 255, 0.5);
	}
	.spectators {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
		padding-top: 0.5rem;
		border-top: 1px solid rgba(255, 255, 255, 0.08);
	}
	:global(.app[data-skin='light']) .spectators {
		border-top-color: rgba(0, 0, 0, 0.08);
	}
	.spectators h3 {
		margin: 0;
		font-size: 0.85rem;
		font-weight: 600;
		opacity: 0.75;
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}
	.spectators .count {
		font-size: 0.75rem;
		opacity: 0.6;
	}
	.spectators ul {
		margin: 0;
		padding: 0;
		list-style: none;
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem;
	}
	.spectators li {
		padding: 0.2rem 0.55rem;
		border-radius: 4px;
		background: rgba(255, 255, 255, 0.04);
		font-size: 0.85rem;
	}
	:global(.app[data-skin='light']) .spectators li {
		background: rgba(0, 0, 0, 0.03);
	}
	.spectators li.you {
		outline: 1px solid rgba(246, 196, 84, 0.5);
	}
	.spectators .dim {
		opacity: 0.6;
		margin-left: 0.35rem;
		font-style: italic;
	}
	.err {
		color: salmon;
		font-size: 0.9rem;
	}

	.lobby {
		max-width: 48rem;
		margin: 0 auto;
		padding: 1.25rem 1rem;
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}
	.lobby header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 1rem;
		flex-wrap: wrap;
	}
	.room-code {
		font-family: ui-monospace, monospace;
		font-size: 1.4rem;
		font-weight: 700;
		letter-spacing: 0.08em;
		padding: 0.2rem 0.8rem;
		border-radius: 4px;
		background: rgba(246, 196, 84, 0.2);
		border: 0;
		color: inherit;
		cursor: pointer;
	}
	.phase {
		font-size: 0.8rem;
		opacity: 0.7;
		margin-left: 0.75rem;
		text-transform: uppercase;
		letter-spacing: 0.05em;
	}
	.lobby-actions {
		display: flex;
		gap: 0.4rem;
		flex-wrap: wrap;
	}
	.slots {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
	}
	.slot {
		display: grid;
		grid-template-columns: auto auto 1fr auto auto auto;
		align-items: center;
		gap: 0.75rem;
		padding: 0.5rem 0.75rem;
		border-radius: 6px;
		background: rgba(255, 255, 255, 0.03);
	}
	:global(.app[data-skin='light']) .slot {
		background: rgba(0, 0, 0, 0.03);
	}
	.slot.you {
		outline: 1px solid rgba(246, 196, 84, 0.5);
	}
	.dot {
		width: 12px;
		height: 12px;
		border-radius: 50%;
	}
	.seat {
		font-weight: 600;
		min-width: 3.5rem;
	}
	.name {
		opacity: 0.9;
	}
	.type {
		opacity: 0.75;
		font-size: 0.85rem;
	}
	.type-picker {
		font-size: 0.8rem;
	}
	.connecting {
		text-align: center;
		padding: 2rem;
		opacity: 0.7;
	}
</style>
