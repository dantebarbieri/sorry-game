import { defineConfig, mergeConfig } from 'vitest/config';
import viteConfig from './vite.config.ts';

// The app's own config, so `$app/paths` has the same base path as the build.
// The tested code is plain TypeScript and runs in Node.
export default mergeConfig(
	viteConfig,
	defineConfig({
		test: {
			include: ['src/lib/**/__tests__/**/*.test.ts'],
			environment: 'node'
		}
	})
);
