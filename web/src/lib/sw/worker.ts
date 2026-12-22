// The service worker's handlers, written against the small part of the worker scope they use so
// tests can drive them with a fake scope.
//
// Install precaches the shell of one version with reload requests, so no HTTP cache entry from an
// older deploy slips in, and stores the page together with the boot file it references.
// Activate keeps the previous version's cache: an open tab still running that version loads its
// content hashed chunks from there until it reloads. Older versions are deleted.

import { IMMUTABLE_PREFIX, isLater, precacheList, strategy } from './shell.ts';

export type ExtendableEventLike = { waitUntil(promise: Promise<unknown>): void };
export type FetchEventLike = ExtendableEventLike & {
	request: Request;
	respondWith(response: Promise<Response>): void;
};

export type WorkerScope = {
	location: { origin: string };
	caches: CacheStorage;
	fetch(request: Request): Promise<Response>;
	skipWaiting(): Promise<void>;
	clients: { claim(): Promise<void> };
	addEventListener(
		type: 'install' | 'activate',
		listener: (event: ExtendableEventLike) => void
	): void;
	addEventListener(type: 'fetch', listener: (event: FetchEventLike) => void): void;
};

const PREFIX = 'shell-';
// The last good answer of GET /meta lives in a cache of its own, outside the versions of the shell,
// so a new version of the app never throws it away. It is used only when the network does not
// answer, and only for as long as META_MAX_AGE_MS; after that a person offline is told the page
// cannot show its figures, which is better than figures that may no longer be true.
const META_CACHE = 'meta-v1';
const META_MAX_AGE_MS = 14 * 86_400_000;
const KEPT_AT = 'sn-kept-at';
const BOOT_REF = /<script\b[^>]*\ssrc="(\/_app\/immutable\/boot\.[0-9a-f]+\.js)"/g;

// The boot files a page references.
export function bootScripts(html: string): string[] {
	return [...html.matchAll(BOOT_REF)].map((m) => m[1]);
}

export function startWorker(
	scope: WorkerScope,
	opts: { version: string; build: readonly string[]; files: readonly string[] }
): void {
	const cacheName = PREFIX + opts.version;
	const shell = precacheList(opts.build, opts.files);
	const shellSet = new Set(shell);
	const absolute = (path: string) => new URL(path, scope.location.origin).href;

	async function store(cache: Cache, path: string): Promise<Response> {
		const response = await scope.fetch(new Request(absolute(path), { cache: 'reload' }));
		if (!response.ok) throw new Error(`precache of ${path} answered ${response.status}`);
		await cache.put(absolute(path), response.clone());
		return response;
	}

	async function install(): Promise<void> {
		const cache = await scope.caches.open(cacheName);
		const page = await store(cache, '/');
		const boots = bootScripts(await page.text());
		await Promise.all([...shell.filter((p) => p !== '/'), ...boots].map((p) => store(cache, p)));
		await scope.skipWaiting();
	}

	async function activate(): Promise<void> {
		const versions = (await scope.caches.keys()).filter(
			(k) => k.startsWith(PREFIX) && k !== cacheName
		);
		// caches.keys() lists caches in creation order, so the last one is the previous version.
		await Promise.all(versions.slice(0, -1).map((k) => scope.caches.delete(k)));
		await scope.clients.claim();
	}

	async function fromCache(
		request: Request,
		url: URL,
		event: ExtendableEventLike
	): Promise<Response> {
		const anyVersion = url.pathname.startsWith(IMMUTABLE_PREFIX);
		const cached = await scope.caches.match(request, anyVersion ? undefined : { cacheName });
		if (cached) return cached;
		const response = await scope.fetch(request);
		// A later file (left out of the precache) is kept once fetched, after the answer: a cache
		// that cannot keep it (full, or blocked) never costs the page its file.
		if (response.ok && isLater(url.pathname)) {
			const copy = response.clone();
			event.waitUntil(
				scope.caches
					.open(cacheName)
					.then((cache) => cache.put(request, copy))
					.catch(() => undefined)
			);
		}
		return response;
	}

	async function navigation(request: Request): Promise<Response> {
		try {
			return await scope.fetch(request);
		} catch (e) {
			const page = await scope.caches.match(absolute('/'), { cacheName });
			if (page) return page;
			throw e;
		}
	}

	// Network first. A good answer replaces the kept one; an error answer is never kept, and when
	// the network fails or answers an error the kept answer is used if it is young enough.
	async function meta(request: Request): Promise<Response> {
		const cache = await scope.caches.open(META_CACHE);
		const key = absolute(new URL(request.url).pathname);
		let failure: Response | undefined;
		try {
			const response = await scope.fetch(request);
			if (response.ok) {
				const headers = new Headers(response.headers);
				headers.set(KEPT_AT, String(Date.now()));
				const copy = new Response(await response.clone().arrayBuffer(), { headers });
				// A cache that cannot keep it (full, or blocked) never costs the page its answer.
				await cache.put(key, copy).catch(() => undefined);
				return response;
			}
			failure = response;
		} catch (e) {
			const kept = await youngEnough(await cache.match(key));
			if (kept) return kept;
			throw e;
		}
		return (await youngEnough(await cache.match(key))) ?? failure;
	}

	async function youngEnough(kept: Response | undefined): Promise<Response | undefined> {
		if (!kept) return undefined;
		const at = Number(kept.headers.get(KEPT_AT));
		return Number.isFinite(at) && Date.now() - at <= META_MAX_AGE_MS ? kept : undefined;
	}

	scope.addEventListener('install', (event) => event.waitUntil(install()));
	scope.addEventListener('activate', (event) => event.waitUntil(activate()));
	scope.addEventListener('fetch', (event) => {
		const { request } = event;
		if (request.method !== 'GET') return;
		const url = new URL(request.url);
		switch (strategy(url, request.mode, scope.location.origin, shellSet)) {
			case 'cache':
				event.respondWith(fromCache(request, url, event));
				break;
			case 'shell':
				event.respondWith(navigation(request));
				break;
			case 'meta':
				event.respondWith(meta(request));
				break;
			case 'network':
				break;
		}
	});
}
