// Compare the public WASM bridge with the frozen RL1 reference on all three
// relative seat layouts. Includes JSON and the full state returned to the UI.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as wasm from '../src/lib/pkg/sorry_wasm.js';

wasm.initSync({ module: readFileSync(new URL('../src/lib/pkg/sorry_wasm_bg.wasm', import.meta.url)) });
let digest = 2166136261;
const times = [];
for (const side of [1, 2, 3]) {
	for (let seed = 0; seed < 64; seed++) {
		const config = { strategy_names: ['Grandmaster', 'Grandmaster'], seats: [0, side], seed };
		const game = JSON.parse(wasm.create_interactive_game(JSON.stringify(config)));
		while (game.state.action_needed.type !== 'GameOver') {
			const start = performance.now();
			const result = JSON.parse(wasm.apply_bot_action(game.game_id, 'Grandmaster'));
			times.push(performance.now() - start);
			game.state = result.state;
			for (const byte of Buffer.from(JSON.stringify(result.action))) {
				digest = Math.imul(digest ^ byte, 16777619) >>> 0;
			}
		}
		wasm.destroy_interactive_game(game.game_id);
	}
}
assert.deepEqual([digest, times.length], [1061194044, 25591]);
times.sort((a, b) => a - b);
console.log({ decisions: times.length, p99_ms: times[Math.floor(times.length * 0.99)], max_ms: times.at(-1) });
