import { loadWasm, parseJsonOrThrow } from '#lib/wasm.ts';

export interface StrategyDescription {
	name: string;
	summary: string;
	complexity: string;
}

let descriptions = $state<StrategyDescription[]>([]);
let loading: Promise<void> | null = null;

/** Load the engine's strategy descriptions for {@link strategyInfo}. */
export function loadStrategyInfo(): Promise<void> {
	loading ??= loadWasm()
		.then((wasm) => {
			descriptions = parseJsonOrThrow<StrategyDescription[]>(wasm.get_strategy_descriptions());
		})
		.catch((e) => {
			loading = null;
			console.warn('[bots] failed to load strategy metadata', e);
		});
	return loading;
}

/** What the engine says about a strategy, once loaded. */
export function strategyInfo(name: string): StrategyDescription | undefined {
	return descriptions.find((d) => d.name === name);
}
