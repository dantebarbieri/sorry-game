<script lang="ts">
	import { onMount } from 'svelte';
	import { describeAction } from '#lib/board/a11y.ts';
	import type { GameHistory } from '#lib/board/actions.ts';
	import type { BoardGeometry } from '#lib/board/geometry.ts';
	import { accounts } from '#lib/play/accounts.svelte.ts';
	import { grades, marks, trend, type Grade, type Evaluation, type PrivateGame, type Review } from '#lib/play/review.ts';
	import { PLAYER_NAMES } from '#lib/play/types.ts';
	import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';

	const { history, personal, geometry, seatSides, privateGame, jump, animating, position = 0 }: {
		position?: number;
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
	let filter = $state<Grade | null>(null);
	let expanded = $state(false);
	let focused = $state(false);
	let shown = $derived(report?.choices.filter(c => !filter || c.grade === filter) ?? []);
	let previous = $derived(shown.findLast(c => c.index < position));
	let next = $derived(shown.find(c => c.index > position));
	let current = $derived(shown.find(c => c.index === position));

	function visit(index: number) {
		if (animating || !jump) return;
		expanded = false;
		focused = true;
		jump(index);
	}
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

{#snippet mark(grade?: Grade | null)}
	{#if grade}<strong><b data-grade={grade} aria-hidden="true">{marks[grade]}</b> {grade}</strong>{/if}
{/snippet}

{#snippet explanation(choice: Review['choices'][number])}
	<p>{choice.best ? `This play ${reason(choice.played, choice.alternative)}` : `The alternative ${reason(choice.alternative, choice.played)}`}.</p>
	<p>{@render outcome(choice.played)}</p>
	{#if choice.grandmaster}
		<p><strong>Grandmaster would play:</strong>
			{describeAction(choice.grandmaster.play, seat, geometry, seatSides)}
			({choice.grandmaster.matched ? 'Same move' : 'Different move'})</p>
	{/if}
	<p>{choice.best ? 'Next lower score' : 'Best score'}: {@render outcome(choice.alternative)}</p>
{/snippet}

{#if failed}
	<p>Review unavailable for this replay.</p>
{:else if report}
	<section aria-label="Game review">
		{#if personal}
			<strong>Game review · {PLAYER_NAMES[seatSides?.[seat] ?? seat]}</strong>
		{:else}
		<label>Game review
			<select bind:value={seat} aria-label="Review player" onchange={() => { filter = null; focused = false; }}>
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
				({matched} of {eligible.length} decisions).</p>
		{/if}
		<p><strong>Draw luck:</strong> {report.playable} of {report.draws} draws could move a pawn; {report.expected.toFixed(1)} expected ({signed(Number((report.playable - report.expected).toFixed(1)))}).</p>
		<details>
			<summary>How to read the review</summary>
			<p>Gaps under two points and tied top plays are Close. A lead earns Best, or Great from 12 points. Brilliant also requires giving up personal progress to set opponents back with the same bonus. Shortfalls earn Inaccuracy, Mistake from eight or Blunder from 25. Comparisons show the next distinct score even when another play tied.</p>
			{#if eligible.length}<p>Grandmaster uses only what the player could see. Agreement is separate from the grade.</p>{/if}
			<p>Each legal play from the acting hand is scored after slides and bumps. Progress counts forward distance saved to Home (Start counts as 100), plus ¼ of opponents’ lost progress, 8 for another turn or 500 for finishing. Forced plays and choices with equal scores throughout are skipped. This one-play comparison can miss longer plans and the value of saved cards.</p>
			<p>Luck compares draws with unseen cards before each draw, pooling unknown hands with the deck. It measures mobility only. Official ratings are unchanged.</p>
			{#if report.analyzer === 'sorry-2'}
				<p>Elo compares your choices with 11 bot strategies at this table size, hand size and finish rule. It considers the size of missed opportunities, progress, setbacks and bonuses. Four-player Play Out ratings give a common scale. The range comes from bot games. Small differences mean little, and very strong play can exceed the scale.</p>
			{/if}
		</details>
		{#if report.choices.length}
			{#if report.choices[0].grade}
				<div class="grades" role="group" aria-label="Filter decisions">
					<button aria-pressed={!filter} onclick={() => { filter = null; expanded = true; }}>All {report.choices.length}</button>
					{#each grades as grade}
						{@const count = report.choices.filter(c => c.grade === grade).length}
						<button disabled={!count} aria-pressed={filter === grade} aria-label={`${grade} ${count}`}
							onclick={() => { filter = grade === filter ? null : grade; expanded = true; }}>
							{@render mark(grade)} {count}
						</button>
					{/each}
				</div>
			{/if}
			<details bind:open={expanded}>
				<summary>Compare decisions ({shown.length})</summary>
				<ol>
					{#each shown as choice (choice.index)}
						<li>
							{#if jump}
								<button disabled={animating} onclick={() => visit(choice.index)}>Before play {choice.index + 1}</button>
							{:else}
								Play {choice.index + 1} ·
							{/if}
							{@render mark(choice.grade)}
							<details><summary>{describeAction(choice.played.play, seat, geometry, seatSides)}</summary>
								{@render explanation(choice)}
							</details>
						</li>
					{/each}
				</ol>
			</details>
			{#if jump && focused && !expanded}
				<section aria-label="Replay insights">
					<button disabled={animating || !previous} onclick={() => previous && visit(previous.index)}>Previous insight</button>
					<button disabled={animating || !next} onclick={() => next && visit(next.index)}>Next insight</button>
					<button aria-label="Hide insights" onclick={() => focused = false}>×</button>
					<div aria-live="polite">
						{#if current}
							{@render mark(current.grade)} · Play {position + 1}
							<details><summary>{describeAction(current.played.play, seat, geometry, seatSides)}</summary>
								{@render explanation(current)}
							</details>
						{:else}Choose an insight to return to a reviewed play.{/if}
					</div>
				</section>
			{/if}
		{/if}
	</section>
{/if}

<style>
	section { font-size: .9rem; line-height: 1.45; overflow-wrap: anywhere; flex: none; }
	label { font-weight: bold; }
	select, button { padding: .4rem; margin-inline: .25rem; min-height: 44px; min-width: 44px; }
	p { margin: .25rem 0; }
	summary { cursor: pointer; padding: .3rem 0; }
	ol { margin: 0; padding: 0; list-style: none; max-height: 15rem; overflow-y: auto; }
	li { border-top: 1px solid currentColor; padding-block: .6rem; }
	span { display: block; font-weight: 600; }
	.grades { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 7.5rem), 1fr)); gap: .25rem; }
	.grades button { margin: 0; font-size: .8rem; padding: .25rem; }
	.grades [aria-pressed='true'] { outline: 2px solid currentColor; outline-offset: -3px; }
	b { display: inline-block; border-radius: 50%; width: 1.4rem; line-height: 1.4rem; text-align: center; color: white; background: #455064; }
	b[data-grade='Brilliant'] { background: #00685e; }
	b[data-grade='Great'] { background: #2158a6; }
	b[data-grade='Best'] { background: #247036; }
	b[data-grade='Inaccuracy'] { background: #805500; }
	b[data-grade='Mistake'] { background: #9a4108; }
	b[data-grade='Blunder'] { background: #ad2525; }
</style>
