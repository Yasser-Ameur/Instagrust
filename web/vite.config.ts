import { readFileSync } from 'node:fs';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import type { Plugin } from 'vite';
import { defineConfig } from 'vitest/config';
import { cspSafe } from './scripts/csp-adapter.mjs';
import { legalTokens } from './scripts/legal-tokens.ts';
import { productName } from './scripts/product-name.mjs';

// The product name lives in product.toml only (ADR-1); it reaches the client as __PRODUCT_NAME__.
const name = productName(readFileSync(new URL('../product.toml', import.meta.url), 'utf8'));

// The source link the footer shows when GET /meta does not answer (AGPL-3.0 section 13). It is
// read from SN_SOURCE_URL at build time and must be an absolute http or https URL when set.
const sourceUrl = process.env.SN_SOURCE_URL ?? '';
if (sourceUrl !== '' && !/^https?:\/\/[^\s]+$/.test(sourceUrl)) {
	throw new Error(`SN_SOURCE_URL must be an http or https URL, got ${JSON.stringify(sourceUrl)}`);
}

// Where the static app is written: build/ by default; the build output test writes to a folder of
// its own through SN_WEB_OUT, so running the tests leaves build/ as it was.
const out = process.env.SN_WEB_OUT || 'build';

// snd listens here in development (deploy/dev.toml); it also serves /m/* when dev_serve_media is on.
// The keys end with a slash so /manifest.webmanifest, /me or /mod stay with the dev server.
const snd = 'http://127.0.0.1:8080';

// The video player and hls.js are loaded only when a page shows a video. Their chunks are named
// media- so the service worker can leave them out of its precache and the build checks can find
// them. Every other chunk keeps the name kit gives it.
const PLAYER_MODULE = /\/(VideoPlayer\.svelte|hls\.js\/.*)$/;
// What only capture, reels, stories and the moderators' screens use: their pages, and chunks made
// of nothing else. Named `later` (a page `5.later.[hash].js`, a chunk `later.[hash].js`, a style sheet
// `[name].later.[hash].css`), so the service worker leaves them out of its precache and keeps
// them once they are first fetched (lib/sw/shell.ts).
const LATER_PAGE = /\/src\/routes\/\(app\)\/(new\/capture|reels|stories|mod)\//;
const LATER_MODULE =
	/\/(src\/routes\/\(app\)\/(new\/capture|reels|stories|mod)\/|src\/lib\/(capture|mod)\/|src\/lib\/player\/(?!lazy\.ts)|src\/lib\/components\/(StoryTray|ReelPlayer|VideoPlayer)\.svelte|node_modules\/hls\.js\/)/;
const base = (name: string) => name.replace(/^.*\//, '').replace(/\.[^.]*$/, '');
const playerChunks: Plugin = {
	name: 'player-chunks',
	apply: 'build',
	outputOptions(options) {
		const named = options.chunkFileNames;
		const entries = options.entryFileNames;
		const assets = options.assetFileNames;
		if (named === undefined || typeof entries !== 'string' || typeof assets !== 'string')
			return null;
		// Names of the chunks named later or media-, whose style sheets are only needed with them.
		const laterNames = new Set<string>();
		const later = (name: string, chunkName: string) => {
			laterNames.add(base(chunkName));
			return name.replace('[hash]', 'later.[hash]');
		};
		return {
			...options,
			chunkFileNames: (chunk) => {
				const name = typeof named === 'function' ? named(chunk) : named;
				const ids = chunk.moduleIds.map((id) => id.split('?')[0]);
				if (ids.some((id) => PLAYER_MODULE.test(id))) {
					laterNames.add(base(chunk.name));
					return name.replace('[hash]', 'media-[hash]');
				}
				return ids.length > 0 && ids.every((id) => LATER_MODULE.test(id))
					? later(name, chunk.name)
					: name;
			},
			// A page's entry holds the page module (its facade is kit's own node module).
			entryFileNames: (chunk) =>
				chunk.moduleIds.some((id) => LATER_PAGE.test(id)) ? later(entries, chunk.name) : entries,
			assetFileNames: (asset) =>
				asset.names.some((n) => n.endsWith('.css') && laterNames.has(base(n)))
					? assets.replace('[hash]', 'later.[hash]')
					: assets
		};
	}
};

export default defineConfig({
	plugins: [
		sveltekit({
			// A single page app: Caddy answers every unknown path with index.html (DESIGN 4.6). The
			// wrapper moves the boot code out of the pages so the content security policy allows it.
			adapter: cspSafe(
				adapter({ pages: out, assets: out, fallback: 'index.html' }),
				out,
				'index.html'
			)
		}),
		playerChunks,
		legalTokens()
	],
	build: {
		// The player's import preloads its style sheet and none of its code. A preload that fails
		// offline leaves the browser holding that file failed for the page's life, so with the code
		// unfetched a failed style sheet stays a failure the same import can recover from in place.
		modulePreload: {
			resolveDependencies: (file, deps) =>
				/(^|\/)media-[^/]*\.js$/.test(file) ? deps.filter((d) => d.endsWith('.css')) : deps
		}
	},
	define: {
		__PRODUCT_NAME__: JSON.stringify(name),
		__SOURCE_URL__: JSON.stringify(sourceUrl)
	},
	server: {
		port: 5173,
		strictPort: true,
		proxy: {
			'/api/': { target: snd, ws: true },
			'/m/': { target: snd }
		}
	},
	test: {
		include: ['src/**/*.test.ts', 'scripts/**/*.test.ts', 'test/**/*.test.ts'],
		environment: 'node'
	}
});
