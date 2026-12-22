// A fake service worker scope: in-memory caches, a scripted fetch and captured listeners.
import { vi } from 'vitest';
import type { WorkerScope } from '../src/lib/sw/worker.ts';

export const ORIGIN = 'https://app.example.org';

function keyOf(r: Request | string): string {
	return typeof r === 'string' ? new URL(r, ORIGIN).href : r.url;
}

export class FakeCache {
	store = new Map<string, Response>();
	async put(r: Request | string, res: Response) {
		this.store.set(keyOf(r), res);
	}
	async match(r: Request | string) {
		return this.store.get(keyOf(r))?.clone();
	}
}

export class FakeCaches {
	named = new Map<string, FakeCache>();
	async open(name: string) {
		let cache = this.named.get(name);
		if (!cache) {
			cache = new FakeCache();
			this.named.set(name, cache);
		}
		return cache;
	}
	async keys() {
		return [...this.named.keys()];
	}
	async delete(name: string) {
		return this.named.delete(name);
	}
	async has(name: string) {
		return this.named.has(name);
	}
	async match(r: Request | string, opts?: { cacheName?: string }) {
		const caches = opts?.cacheName
			? [this.named.get(opts.cacheName)].filter((c) => c !== undefined)
			: [...this.named.values()];
		for (const cache of caches) {
			const hit = await cache.match(r);
			if (hit) return hit;
		}
		return undefined;
	}
}

export type Listener = (event: Record<string, unknown>) => void;

export function fakeScope(serve: (req: Request) => Response | Promise<Response>) {
	const listeners: Record<string, Listener> = {};
	const requests: Request[] = [];
	const caches = new FakeCaches();
	let online = true;
	const scope = {
		location: { origin: ORIGIN },
		caches: caches as unknown as CacheStorage,
		fetch: async (r: Request) => {
			requests.push(r);
			if (!online) throw new TypeError('Failed to fetch');
			return serve(r);
		},
		skipWaiting: vi.fn(async () => {}),
		clients: { claim: vi.fn(async () => {}) },
		addEventListener: (type: string, listener: Listener) => {
			listeners[type] = listener;
		}
	};
	return {
		scope: scope as unknown as WorkerScope,
		raw: scope,
		caches,
		requests,
		listeners,
		offline: () => {
			online = false;
		}
	};
}

export async function dispatch(listener: Listener, extra: Record<string, unknown> = {}) {
	const waits: Promise<unknown>[] = [];
	let responded: Promise<Response> | undefined;
	listener({
		waitUntil: (p: Promise<unknown>) => waits.push(p),
		respondWith: (p: Promise<Response>) => {
			responded = p;
		},
		...extra
	});
	await Promise.all(waits);
	return responded === undefined ? undefined : await responded;
}
