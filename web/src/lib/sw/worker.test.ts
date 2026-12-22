import { describe, expect, it, vi } from 'vitest';
import { startWorker } from './worker.ts';
import { ORIGIN, dispatch, fakeScope } from '../../../test/fake-worker.ts';

const BOOT = '/_app/immutable/boot.1a2b3c4d.js';
const INDEX = `<!doctype html><html><body><div><script src="${BOOT}"></script></div></body></html>`;

const build = ['/_app/immutable/entry/start.abc.js', '/_app/immutable/nodes/0.def.js'];
const files = ['/icon.svg'];

function serveSite(req: Request): Response {
	const path = new URL(req.url).pathname;
	if (path === '/') return new Response(INDEX, { headers: { 'Content-Type': 'text/html' } });
	if ([...build, ...files, BOOT, '/manifest.webmanifest'].includes(path)) {
		return new Response(`file ${path}`);
	}
	return new Response('missing', { status: 404 });
}

function getRequest(path: string, mode: RequestMode = 'cors', method = 'GET') {
	return { url: ORIGIN + path, method, mode } as unknown as Request;
}

describe('service worker', () => {
	it('precaches the shell with reload requests, including the boot file of the page', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		expect(w.requests.length).toBeGreaterThan(0);
		for (const r of w.requests) expect(r.cache).toBe('reload');
		const cache = w.caches.named.get('shell-v2');
		expect(cache).toBeDefined();
		for (const path of ['/', BOOT, '/manifest.webmanifest', ...build, ...files]) {
			expect(cache?.store.has(ORIGIN + path), path).toBe(true);
		}
		expect(w.raw.skipWaiting).toHaveBeenCalled();
	});

	it('fails the install when a shell file is missing, so the old worker stays', async () => {
		const w = fakeScope((req) =>
			new URL(req.url).pathname === '/icon.svg' ? new Response('', { status: 404 }) : serveSite(req)
		);
		startWorker(w.scope, { version: 'v2', build, files });
		await expect(dispatch(w.listeners.install)).rejects.toThrow('/icon.svg');
		expect(w.raw.skipWaiting).not.toHaveBeenCalled();
	});

	it('never answers or stores the API or media', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		const stored = w.caches.named.get('shell-v2')?.store.size;
		for (const path of ['/api/v1/feed/home', '/m/ab/cd/x.jpg']) {
			expect(await dispatch(w.listeners.fetch, { request: getRequest(path) })).toBeUndefined();
		}
		expect(
			await dispatch(w.listeners.fetch, {
				request: { url: 'https://media.example.org/m/x.jpg', method: 'GET', mode: 'no-cors' }
			})
		).toBeUndefined();
		expect(w.caches.named.get('shell-v2')?.store.size).toBe(stored);
	});

	it('never answers or stores an Instant or its photo', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		const stored = w.caches.named.get('shell-v2')?.store.size;
		const paths = [
			'/api/v1/instants',
			'/api/v1/instants/12345/open',
			'/api/v1/me/instants',
			'/api/v1/me/instants/12345',
			'/api/v1/me/instants/settings'
		];
		for (const path of paths) {
			expect(await dispatch(w.listeners.fetch, { request: getRequest(path) })).toBeUndefined();
		}
		expect(w.caches.named.get('shell-v2')?.store.size).toBe(stored);
		for (const cache of w.caches.named.values())
			for (const key of cache.store.keys()) expect(String(key)).not.toContain('instants');
	});

	it('ignores requests that are not GET', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		const res = await dispatch(w.listeners.fetch, {
			request: getRequest(build[0], 'cors', 'POST')
		});
		expect(res).toBeUndefined();
	});

	it('serves an offline navigation from the cached shell page', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		w.offline();
		const res = await dispatch(w.listeners.fetch, { request: getRequest('/u/ada', 'navigate') });
		expect(await res?.text()).toBe(INDEX);
	});

	it('goes to the network first for a navigation', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		const before = w.requests.length;
		await dispatch(w.listeners.fetch, { request: getRequest('/', 'navigate') });
		expect(w.requests.length).toBe(before + 1);
	});

	it('keeps a file left out of the precache once it was fetched, so that page opens offline later', async () => {
		const later = '/_app/immutable/nodes/5.later.abc.js';
		const w = fakeScope((req) =>
			new URL(req.url).pathname === later ? new Response('reels page') : serveSite(req)
		);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		expect(w.caches.named.get('shell-v2')?.store.has(ORIGIN + later)).toBe(false);
		const first = await dispatch(w.listeners.fetch, { request: getRequest(later) });
		expect(await first?.text()).toBe('reels page');
		w.offline();
		const again = await dispatch(w.listeners.fetch, { request: getRequest(later) });
		expect(await again?.text()).toBe('reels page');
	});

	it('answers a later file even when keeping it in the cache fails', async () => {
		const later = '/_app/immutable/nodes/5.later.abc.js';
		const w = fakeScope((req) =>
			new URL(req.url).pathname === later ? new Response('reels page') : serveSite(req)
		);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		(await w.caches.open('shell-v2')).put = () =>
			Promise.reject(new DOMException('full', 'QuotaExceededError'));
		// The keeping is handed to waitUntil after the answer; it must settle, its failure swallowed.
		const kept: Promise<unknown>[] = [];
		const res = await dispatch(w.listeners.fetch, {
			request: getRequest(later),
			waitUntil: (p: Promise<unknown>) => kept.push(p)
		});
		expect(await res?.text()).toBe('reels page');
		expect(kept).toHaveLength(1);
		expect(
			await kept[0].then(
				() => 'settled',
				() => 'rejected'
			)
		).toBe('settled');
	});

	it('fails a later file at once offline when it was never fetched, so the page can say so', async () => {
		const w = fakeScope(serveSite);
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		w.offline();
		await expect(
			dispatch(w.listeners.fetch, { request: getRequest('/_app/immutable/nodes/8.later.abc.js') })
		).rejects.toThrow();
	});

	it('keeps the previous version so open tabs still load their chunks, and drops older ones', async () => {
		const w = fakeScope(serveSite);
		const old = await w.caches.open('shell-v0');
		await old.put(ORIGIN + '/_app/immutable/nodes/9.v0.js', new Response('v0 chunk'));
		const previous = await w.caches.open('shell-v1');
		await previous.put(ORIGIN + '/_app/immutable/nodes/9.old.js', new Response('old chunk'));
		startWorker(w.scope, { version: 'v2', build, files });
		await dispatch(w.listeners.install);
		await dispatch(w.listeners.activate);
		expect(await w.caches.keys()).toEqual(['shell-v1', 'shell-v2']);
		expect(w.raw.clients.claim).toHaveBeenCalled();
		w.offline();
		const res = await dispatch(w.listeners.fetch, {
			request: getRequest('/_app/immutable/nodes/9.old.js')
		});
		expect(await res?.text()).toBe('old chunk');
	});
});

describe('service worker, GET /meta', () => {
	const META = '/api/v1/meta';
	const body = (n: number) => JSON.stringify({ deletion_grace_days: n });
	const day = 86_400_000;

	function setup(serve: (req: Request) => Response) {
		const w = fakeScope((req) =>
			new URL(req.url).pathname === META ? serve(req) : serveSite(req)
		);
		startWorker(w.scope, { version: 'v2', build, files });
		return w;
	}
	const ask = (w: ReturnType<typeof setup>) =>
		dispatch(w.listeners.fetch, { request: getRequest(META) });

	it('answers from the network and keeps the answer', async () => {
		const w = setup(
			() => new Response(body(30), { headers: { 'Content-Type': 'application/json' } })
		);
		await dispatch(w.listeners.install);
		const res = await ask(w);
		expect(await res?.text()).toBe(body(30));
		expect(w.caches.named.get('meta-v1')?.store.has(ORIGIN + META)).toBe(true);
	});

	it('answers offline with the last answer it kept', async () => {
		const w = setup(() => new Response(body(30)));
		await dispatch(w.listeners.install);
		await ask(w);
		w.offline();
		const res = await ask(w);
		expect(await res?.text()).toBe(body(30));
	});

	it('prefers the network, and a newer answer replaces the kept one', async () => {
		let grace = 30;
		const w = setup(() => new Response(body(grace)));
		await dispatch(w.listeners.install);
		await ask(w);
		grace = 21;
		expect(await (await ask(w))?.text()).toBe(body(21));
		w.offline();
		expect(await (await ask(w))?.text()).toBe(body(21));
	});

	it('answers with the kept copy while the server answers an error', async () => {
		let up = true;
		const w = setup(() =>
			up ? new Response(body(30)) : new Response('bad gateway', { status: 502 })
		);
		await dispatch(w.listeners.install);
		await ask(w);
		up = false;
		expect(await (await ask(w))?.text()).toBe(body(30));
	});

	it('shows the error when there is no copy, and never keeps an error', async () => {
		const w = setup(() => new Response('bad gateway', { status: 502 }));
		await dispatch(w.listeners.install);
		const res = await ask(w);
		expect(res?.status).toBe(502);
		expect(w.caches.named.get('meta-v1')?.store.size ?? 0).toBe(0);
	});

	it('fails offline when it never kept an answer', async () => {
		const w = setup(() => new Response(body(30)));
		await dispatch(w.listeners.install);
		w.offline();
		await expect(ask(w)).rejects.toThrow();
	});

	it('does not use a copy older than 14 days, so offline never shows stale figures for long', async () => {
		const w = setup(() => new Response(body(30)));
		await dispatch(w.listeners.install);
		const now = Date.now();
		const spy = vi.spyOn(Date, 'now').mockReturnValue(now);
		await ask(w);
		w.offline();
		spy.mockReturnValue(now + 13 * day);
		expect(await (await ask(w))?.text()).toBe(body(30));
		spy.mockReturnValue(now + 15 * day);
		await expect(ask(w)).rejects.toThrow();
		spy.mockRestore();
	});

	it('keeps the copy when a new version of the app takes over', async () => {
		const w = setup(() => new Response(body(30)));
		await dispatch(w.listeners.install);
		await ask(w);
		await dispatch(w.listeners.activate);
		w.offline();
		expect(await (await ask(w))?.text()).toBe(body(30));
	});

	it('leaves every other call of the API to the network', async () => {
		const w = setup(() => new Response(body(30)));
		await dispatch(w.listeners.install);
		for (const path of ['/api/v1/feed/home', '/api/v1/metadata', '/api/v1/meta/x']) {
			expect(await dispatch(w.listeners.fetch, { request: getRequest(path) })).toBeUndefined();
		}
	});
});
