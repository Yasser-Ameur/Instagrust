// What the service worker keeps: the app shell only. Media, the API and the chat wasm are never
// cached by it (PRD section 6, offline; DESIGN 4.6 serves media with its own long lived headers).

const NEVER_PREFIXES = ['/m/', '/api/', '/wasm/'];
const MEDIA_EXTENSION = /\.(jpe?g|png|webp|gif|avif|heic|mp4|webm|mov|m3u8|m4s|ts|mp3|ogg|opus)$/i;
// The app's own PNG icons sit at the root and are part of the shell, so an installed app shows
// its icon offline; every other PNG is media.
const ICON = /^\/(icon-[a-z0-9-]+|apple-touch-icon)\.png$/;

// Content hashed files: a name never changes its bytes, so any cached copy, from this version
// or the one before, is correct. The boot files written by scripts/csp-adapter.mjs live here too.
export const IMMUTABLE_PREFIX = '/_app/immutable/';

function isShellPath(path: string): boolean {
	if (NEVER_PREFIXES.some((prefix) => path.startsWith(prefix))) return false;
	return ICON.test(path) || !MEDIA_EXTENSION.test(path);
}

// The video player and hls.js, built as chunks named media- (vite.config.ts): fetched when a page
// first shows a video, never precached, so installing the app does not download them.
const PLAYER_CHUNK = /^\/_app\/immutable\/chunks\/media-[^/]+\.js$/;

// What only capture, reels and stories need, named `later` (vite.config.ts): left out of the
// precache, fetched on first use and kept from then on (worker.ts), so installing the app does
// not download them and a page visited once opens offline.
export function isLater(path: string): boolean {
	return /^\/_app\/immutable\/(nodes|chunks|assets)\/([^/]*\.)?later\./.test(path);
}

// The paths to precache: the shell page, the built app files but the player and the later files,
// and the static files that are not media (the manifest and the icons). The page's boot file is
// added from the page.
export function precacheList(build: readonly string[], files: readonly string[]): string[] {
	const all = ['/', '/manifest.webmanifest', ...build, ...files];
	return [...new Set(all.filter((p) => isShellPath(p) && !PLAYER_CHUNK.test(p) && !isLater(p)))];
}

export type Strategy = 'cache' | 'shell' | 'meta' | 'network';

// The server's own statement of what it is and who runs it: the one call of the API the worker
// answers, network first, so a person who comes back offline still reads the last figures.
const META_PATH = '/api/v1/meta';

// How the service worker answers one GET: a content hashed or precached file from the caches, a
// navigation from the network with the cached shell page as the offline answer, `GET /meta` from
// the network with its last good answer as the offline one, and everything else from the network
// untouched.
export function strategy(
	url: URL,
	mode: RequestMode,
	origin: string,
	shell: ReadonlySet<string>
): Strategy {
	if (url.origin === origin && url.pathname === META_PATH && url.search === '') return 'meta';
	if (url.origin !== origin || !isShellPath(url.pathname)) return 'network';
	if (mode === 'navigate') return 'shell';
	if (url.pathname.startsWith(IMMUTABLE_PREFIX) || shell.has(url.pathname)) return 'cache';
	return 'network';
}
