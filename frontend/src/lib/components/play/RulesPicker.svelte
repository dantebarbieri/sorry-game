<script lang="ts">
	import {
		MAX_HAND_SIZE,
		SUGGESTED_HAND_SIZE,
		baseLabel,
		parseRules,
		rulesName
	} from '#lib/play/rules-name.ts';

	interface Props {
		/** Full rules name, such as `PlayOut+Grudges3`. */
		value: string;
		bases?: string[];
		onChange: (rules: string) => void;
	}

	const { value, bases = ['Standard', 'PlayOut'], onChange }: Props = $props();

	const parts = $derived(parseRules(value));
	const sizes = Array.from({ length: MAX_HAND_SIZE }, (_, i) => i + 1);
</script>

<label>
	Rules
	<select
		value={parts.base}
		onchange={(e) => onChange(rulesName({ ...parts, base: e.currentTarget.value }))}
	>
		{#each bases as b (b)}
			<option value={b}>{baseLabel(b)}</option>
		{/each}
	</select>
</label>
<label>
	Holding Grudges
	<select
		value={parts.handSize}
		onchange={(e) => onChange(rulesName({ ...parts, handSize: Number(e.currentTarget.value) }))}
	>
		<option value={0}>Off</option>
		{#each sizes as n (n)}
			<option value={n}>
				Hold {n}
				{n === 1 ? 'card' : 'cards'}{n === SUGGESTED_HAND_SIZE ? ' (suggested)' : ''}
			</option>
		{/each}
	</select>
</label>

<style>
	label {
		display: flex;
		flex-direction: column;
		font-size: 0.8rem;
		gap: 0.3rem;
		opacity: 0.9;
	}
	select {
		background: rgba(255, 255, 255, 0.06);
		color: inherit;
		border: 1px solid rgba(255, 255, 255, 0.12);
		border-radius: 4px;
		padding: 0.3rem 0.5rem;
		font: inherit;
		min-width: 0;
	}
	:global(.app[data-skin='light']) select {
		background: rgba(0, 0, 0, 0.03);
		border-color: rgba(0, 0, 0, 0.12);
	}
</style>
