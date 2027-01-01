<script lang="ts">
	import { onMount } from 'svelte';
	import { describeAction } from '#lib/board/a11y.ts';
	import type { GameHistory } from '#lib/board/actions.ts';
	import type { BoardGeometry } from '#lib/board/geometry.ts';
	import { accounts } from '#lib/play/accounts.svelte.ts';
	import { trend, type Evaluation, type PrivateGame, type Review } from '#lib/play/review.ts';
	import { PLAYER_NAMES } from '#lib/play/types.ts';
	import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';

	const { history, personal, geometry, seatSides, privateGame, jump, animating }: {
		history?: GameHistory;
		personal?: { seat: number; report: Review };
		geometry: BoardGeometry;
		seatSides?: number[];
		privateGame?: PrivateGame;
		jump?: (index: number) => void;
		animating?: boolean;
	} = $props();

	let reports = $state.raw<Review[]>([]);
	let failed = $state(false);
	let seat = $state(0);
	let report = $derived(personal?.report ?? reports[seat]);
	let eligible = $derived(report?.choices.filter(c => c.grandmaster) ?? []);
	let matched = $derived(eligible.filter(c => c.grandmaster?.matched).length);
	onMount(async () => {
		if (!history) {
			seat = personal?.seat ?? 0;
			return;
		}
		try {
			const wasm = await loadWasm();
			// A u64 seed can round beyond u64 in JS. Analysis never needs it.
			const input = JSON.stringify({ history: { ...history, seed: 0 }, sides: seatSides });
			reports = parseJsonOrThrow<Review[]>(wasm.review_game(input));
			const id = accounts.client?.getState().account?.id;
			if (id) seat = privateGame?.seats.find(s => s.account_id === id)?.seat ?? 0;
		} catch {
			failed = true;
		}
	});

	$effect(() => {
		if (!privateGame) return;
		const client = accounts.client;
		const own = trend(privateGame, client?.getState().account?.id, reports);
		if (client && own) {
			void client.api(`/v1/me/reviews/sorry/${own.ref}`, {
				method: 'PUT', body: JSON.stringify(own.body)
			}).catch(() => {});
		}
	});

	function signed(value: number) {
		return value > 0 ? `+${value}` : String(value);
	}

	function reason(better: Evaluation, worse: Evaluation) {
		const gain = better.progress - worse.progress;
		const delay = better.setback - worse.setback;
		const bonus = better.bonus - worse.bonus;
		if (bonus > Math.max(gain, delay / 4)) {
			return better.bonus === 500 ? 'finishes the game for this player' : 'earns another turn';
		}
		return gain >= delay / 4 ? `saves ${gain} more progress points toward Home`
			: `leaves opponents ${delay} progress points farther from Home`;
	}
</script>

{#snippet outcome(e: Evaluation)}
	{describeAction(e.play, seat, geometry, seatSides)}
	<span>Progress {signed(e.progress)} · opponent setback {signed(e.setback)}{e.bonus ? ` · ${e.bonus === 8 ? 'extra turn' : 'finished'}` : ''}</span>
{/snippet}

{#if failed}
	<p>Review unavailable for this replay.</p>
{:else if report}
	<section aria-label="Game review">
		{#if personal}
			<strong>Game review · {PLAYER_NAMES[seatSides?.[seat] ?? seat]}</strong>
		{:else}
		<label>Game review
			<select bind:value={seat} aria-label="Review player">
				{#each reports as _, i}
					<option value={i}>{PLAYER_NAMES[seatSides?.[i] ?? i]}</option>
				{/each}
			</select>
		</label>
		{/if}
		<p><strong>{report.choices.filter(c => c.best).length} of {report.choices.length}</strong> decisions matched the top score.
			{#if report.elo}
				Single-game Elo ≈ <strong>{report.elo[0]}</strong> (rough range {report.elo[1]}–{report.elo[2]}).
			{:else}
				No Elo estimate: {report.choices.length < 12 ? 'at least 12 decisions needed' : 'too few comparable bot games'}.
			{/if}
		</p>
		{#if eligible.length}
			<p><strong>Grandmaster agreement: {Math.round(100 * matched / eligible.length)}%</strong>
				({matched} of {eligible.length} decisions). Grandmaster uses only what the player could see.
				A different move alone doesn’t mean the player made a mistake.</p>
		{/if}
		<p><strong>Draw luck:</strong> {report.playable} of {report.draws} draws could move a pawn; {report.expected.toFixed(1)} expected ({signed(Number((report.playable - report.expected).toFixed(1)))}).</p>
		<details>
			<summary>How to read the review</summary>
			<p>Each legal play from the acting hand is scored after slides and bumps. Progress counts forward distance saved to Home (Start counts as 100), plus ¼ of opponents’ lost progress, 8 for another turn or 500 for finishing. Forced plays and choices with equal scores throughout are skipped. This one-play comparison can miss longer plans and the value of saved cards.</p>
			<p>Luck compares draws with unseen cards before each draw, pooling unknown hands with the deck. It measures mobility only. Elo averages bots with similar top scores under these rules, using four-player Play Out ratings as a common scale. The range uses the middle 80% of bot ratings widened by 40 points each way. It cannot measure skill beyond those bots. Official ratings are unchanged.</p>
		</details>
		{#if report.choices.length}
			<details>
				<summary>Compare decisions ({report.choices.length})</summary>
				<ol>
					{#each report.choices as choice}
						<li>
							{#if jump}
								<button disabled={animating} onclick={() => jump?.(choice.index)}>Before play {choice.index + 1}</button>
							{:else}
								Play {choice.index + 1} ·
							{/if}
							<strong>{choice.best ? 'Top choice' : 'Missed opportunity'}</strong>
							<p>{choice.best ? `This play ${reason(choice.played, choice.alternative)}` : `The alternative ${reason(choice.alternative, choice.played)}`}.</p>
							<p>{@render outcome(choice.played)}</p>
							{#if choice.grandmaster}
								<p><strong>Grandmaster would play:</strong>
									{describeAction(choice.grandmaster.play, seat, geometry, seatSides)}
									({choice.grandmaster.matched ? 'Same move' : 'Different move'})</p>
							{/if}
							<p>{choice.best ? 'Lower score' : 'Best score'}: {@render outcome(choice.alternative)}</p>
						</li>
					{/each}
				</ol>
			</details>
		{/if}
	</section>
{/if}

<style>
	section { font-size: .9rem; line-height: 1.45; overflow-wrap: anywhere; flex: none; }
	label { font-weight: bold; }
	select, button { padding: .4rem; margin-inline: .25rem; min-height: 44px; }
	p { margin: .25rem 0; }
	summary { cursor: pointer; padding: .3rem 0; }
	ol { margin: 0; padding: 0; list-style: none; max-height: 15rem; overflow-y: auto; }
	li { border-top: 1px solid currentColor; padding-block: .6rem; }
	span { display: block; font-weight: 600; }
</style>
