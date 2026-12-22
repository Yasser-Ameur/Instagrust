// Builds harness.ts to one file for the demo run: `vite build --config test/demo/harness.vite.mjs`
// from web/, with SN_HARNESS_OUT the folder to write harness.js to.
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

const web = fileURLToPath(new URL('../../', import.meta.url));

// The chat library holds rune modules (.svelte.ts), which only the Svelte plugin compiles.
export default defineConfig({
	root: web,
	plugins: [svelte()],
	resolve: { alias: { '#lib': `${web}src/lib` } },
	build: {
		outDir: process.env.SN_HARNESS_OUT,
		emptyOutDir: true,
		minify: false,
		lib: {
			entry: `${web}test/demo/harness.ts`,
			formats: ['iife'],
			name: 'DemoHarness',
			fileName: () => 'harness.js'
		}
	}
});
