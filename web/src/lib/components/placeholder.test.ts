import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	MAX_CACHED,
	cachedPlaceholder,
	clearPlaceholders,
	decodePlaceholder,
	requestPlaceholder,
	whenPainted
} from './placeholder.ts';

// Valid ThumbHashes: the same 21 bytes with the last byte changed, so each decodes on its own.
const base = Uint8Array.from(atob('4BcCZZJ2h3dweHh3h3iHh4aAZwh3'), (c) => c.charCodeAt(0));
function hash(n: number): string {
	const bytes = base.slice();
	bytes[bytes.length - 1] = n % 256;
	bytes[bytes.length - 2] = Math.floor(n / 256) % 256;
	return btoa(String.fromCharCode(...bytes));
}

// An idle scheduler driven by the test: each run gets the time budget the test gives it.
function idle() {
	const queue: ((d: { timeRemaining: () => number; didTimeout: boolean }) => void)[] = [];
	return {
		schedule: (fn: (d: { timeRemaining: () => number; didTimeout: boolean }) => void) => {
			queue.push(fn);
		},
		pending: () => queue.length,
		run(budget: number) {
			const fn = queue.shift();
			let left = budget;
			fn?.({ timeRemaining: () => Math.max(0, left--), didTimeout: false });
		}
	};
}

afterEach(() => {
	clearPlaceholders();
	vi.unstubAllGlobals();
});

describe('placeholder cache', () => {
	it('decodes a hash once and answers later requests from the cache', () => {
		const h = hash(1);
		expect(cachedPlaceholder(h)).toBeUndefined();
		const ph = decodePlaceholder(h);
		// The pixels themselves, a few KB, kept for a canvas: no PNG encoding, no data: URL.
		expect(ph).not.toBeNull();
		expect(typeof ph).toBe('object');
		expect(ph!.rgba.length).toBe(ph!.w * ph!.h * 4);
		expect(ph!.w).toBeLessThanOrEqual(32);
		expect(ph!.h).toBeLessThanOrEqual(32);
		expect(cachedPlaceholder(h)).toBe(ph);
	});

	it('remembers a hash that does not decode, as null', () => {
		expect(decodePlaceholder('not base64 at all!')).toBeNull();
		expect(cachedPlaceholder('not base64 at all!')).toBeNull();
		expect(decodePlaceholder('AAAA')).toBeNull();
		expect(decodePlaceholder('')).toBeNull();
	});

	it(`keeps at most ${MAX_CACHED} entries and drops the least recently used`, () => {
		for (let i = 0; i < MAX_CACHED; i++) decodePlaceholder(hash(i));
		// Using the first entry again makes the second one the oldest.
		expect(cachedPlaceholder(hash(0))).toBeTypeOf('object');
		decodePlaceholder(hash(MAX_CACHED));
		expect(cachedPlaceholder(hash(0))).toBeTypeOf('object');
		expect(cachedPlaceholder(hash(1))).toBeUndefined();
		let held = 0;
		for (let i = 0; i <= MAX_CACHED; i++) if (cachedPlaceholder(hash(i)) !== undefined) held++;
		expect(held).toBe(MAX_CACHED);
	});
});

describe('placeholder decoding in idle time', () => {
	it('decodes nothing until the browser is idle, then only what the time budget allows', () => {
		const sched = idle();
		const done: unknown[] = [];
		for (let i = 0; i < 10; i++) {
			requestPlaceholder(hash(100 + i), (url) => done.push(url ?? 'none'), sched.schedule);
		}
		expect(done).toHaveLength(0);
		expect(sched.pending()).toBe(1);
		sched.run(3);
		expect(done.length).toBeGreaterThan(0);
		expect(done.length).toBeLessThan(10);
		while (sched.pending() > 0) sched.run(3);
		expect(done).toHaveLength(10);
	});

	it('answers a cached hash at once and a cancelled request never', () => {
		const sched = idle();
		const h = hash(200);
		decodePlaceholder(h);
		const now: unknown[] = [];
		requestPlaceholder(h, (url) => now.push(url), sched.schedule);
		expect(now).toHaveLength(1);
		const later: unknown[] = [];
		const cancel = requestPlaceholder(hash(201), (url) => later.push(url), sched.schedule);
		cancel();
		while (sched.pending() > 0) sched.run(10);
		expect(later).toHaveLength(0);
		expect(cachedPlaceholder(hash(201))).toBeUndefined();
	});
});

// The first canvas drawn on a page waits for the browser's graphics to start: on a cold start
// that held the main thread for 0.6 to 3 s inside putImageData. A draw before the first
// paint waits for it; the page is not painted yet, so no placeholder is missed on screen.
describe('placeholder drawing before the first paint', () => {
	function paintTiming(painted: boolean) {
		const observers: { cb: () => void; off: boolean }[] = [];
		vi.stubGlobal('performance', { getEntriesByType: () => (painted ? [{}] : []) });
		vi.stubGlobal(
			'PerformanceObserver',
			class {
				o: { cb: () => void; off: boolean };
				constructor(cb: () => void) {
					this.o = { cb, off: false };
					observers.push(this.o);
				}
				observe() {}
				disconnect() {
					this.o.off = true;
				}
			}
		);
		return observers;
	}

	it('waits for the first paint, then draws every waiting placeholder once', () => {
		const observers = paintTiming(false);
		const drawn: number[] = [];
		whenPainted(() => drawn.push(1));
		whenPainted(() => drawn.push(2));
		expect(drawn).toEqual([]);
		expect(observers).toHaveLength(1);
		observers[0].cb();
		expect(drawn).toEqual([1, 2]);
		expect(observers[0].off).toBe(true);
		whenPainted(() => drawn.push(3));
		expect(drawn).toEqual([1, 2, 3]);
	});

	it('draws at once on a page already painted', () => {
		const observers = paintTiming(true);
		const drawn: number[] = [];
		whenPainted(() => drawn.push(1));
		expect(drawn).toEqual([1]);
		expect(observers).toHaveLength(0);
	});
});
