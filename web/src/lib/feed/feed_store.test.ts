import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { FeedPage } from '#lib/api/types.ts';
import { FeedStore, MAX_POSTS, createAnnouncer } from './store.ts';
import {
	deferred,
	feedServer,
	flush,
	keysetServer,
	manualClock,
	post,
	scriptedServer
} from './test-support.ts';

const ids = (s: FeedStore) => s.snapshot.entries.map((e) => e.post.id);

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('feed store: keyset pagination', () => {
	it('sends the server cursor back unchanged and appends pages in order', async () => {
		const server = feedServer(50);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		await store.loadMore();
		expect(server.calls).toEqual([null, 'opaque~20']);
		expect(ids(store)).toEqual(server.ids.slice(0, 40));
		expect(store.snapshot.loaded).toBe(true);
	});

	it('keeps the request id and the position within the page for each post', async () => {
		const server = feedServer(30);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		await store.loadMore();
		expect(store.snapshot.entries).toHaveLength(30);
		const second = store.snapshot.entries[21];
		expect(second.requestId).toBe('ab'.repeat(16));
		expect(second.position).toBe(1);
	});

	it('reaches the end of the feed and asks for nothing more', async () => {
		const server = feedServer(25);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		await store.loadMore();
		expect(store.snapshot.ended).toBe(true);
		await store.loadMore();
		expect(server.calls).toHaveLength(2);
	});

	it('marks an empty feed as loaded and ended', async () => {
		const store = new FeedStore({ fetchPage: feedServer(0).fetchPage });
		await store.loadMore();
		expect(store.snapshot.loaded).toBe(true);
		expect(store.snapshot.ended).toBe(true);
		expect(store.snapshot.entries).toEqual([]);
	});
});

describe('feed store: one request in flight', () => {
	it('starts no second request while one is in flight', async () => {
		const answer = deferred<FeedPage>();
		const fetchPage = vi.fn(() => answer.promise);
		const store = new FeedStore({ fetchPage });
		const a = store.loadMore();
		const b = store.loadMore();
		const c = store.refresh();
		expect(fetchPage).toHaveBeenCalledTimes(1);
		answer.resolve({
			items: [post('5')],
			next_cursor: 'n',
			request_id: 'cd'.repeat(16),
			mode: 'chronological'
		});
		await Promise.all([a, b, c]);
		expect(ids(store)).toEqual(['5']);
	});
});

describe('feed store: deduplication', () => {
	it('drops a post already shown when a later page repeats it', async () => {
		const pages: FeedPage[] = [
			{
				items: [post('9'), post('8'), post('7')],
				next_cursor: 'a',
				request_id: 'r1'.repeat(16),
				mode: 'chronological'
			},
			{
				items: [post('7'), post('6'), post('6')],
				next_cursor: null,
				request_id: 'r2'.repeat(16),
				mode: 'chronological'
			}
		];
		const store = new FeedStore({ fetchPage: async () => pages.shift()! });
		await store.loadMore();
		await store.loadMore();
		expect(ids(store)).toEqual(['9', '8', '7', '6']);
	});
});

describe('feed store: memory bound', () => {
	it(`keeps at most ${MAX_POSTS} posts over a scroll through 2,000 posts`, async () => {
		const server = feedServer(2000);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		let peak = 0;
		for (let i = 0; i < 200 && !store.snapshot.ended; i++) {
			await store.loadMore();
			peak = Math.max(peak, store.snapshot.entries.length);
		}
		expect(server.calls).toHaveLength(100);
		expect(peak).toBeLessThanOrEqual(MAX_POSTS);
		expect(ids(store).at(-1)).toBe(server.ids.at(-1));
		expect(store.snapshot.hasEarlier).toBe(true);
	});

	it('loads the earlier pages back with their own cursors and drops pages at the far end', async () => {
		const server = feedServer(400);
		const store = new FeedStore({ fetchPage: server.fetchPage, maxPosts: 60 });
		for (let i = 0; i < 6; i++) await store.loadMore();
		expect(ids(store)[0]).toBe(server.ids[60]);
		await store.loadEarlier();
		expect(server.calls.at(-1)).toBe('opaque~40');
		expect(ids(store)[0]).toBe(server.ids[40]);
		expect(store.snapshot.entries.length).toBeLessThanOrEqual(60);
		// The dropped last page is fetched again from its own cursor.
		await store.loadMore();
		expect(server.calls.at(-1)).toBe('opaque~100');
		await store.loadEarlier();
		await store.loadEarlier();
		await store.loadEarlier();
		expect(ids(store)[0]).toBe(server.ids[0]);
		expect(store.snapshot.hasEarlier).toBe(false);
	});
});

// What the page does while the end of the list is on screen: load again as soon as the last load
// settled, until the store says the feed ended or failed.
async function scrollToEnd(store: FeedStore, limit = 500): Promise<void> {
	for (let i = 0; i < limit; i++) {
		const s = store.snapshot;
		if (s.ended || s.status !== 'idle') return;
		await store.loadMore();
	}
}

const pageOf = (from: number, n = 20) => Array.from({ length: n }, (_, i) => String(from + i));

describe('feed store: pages that bring nothing new', () => {
	it('stops after a bounded number of requests when the server sends the same cursor back', async () => {
		const server = scriptedServer([
			{ items: pageOf(100), next: 'stuck' },
			{ items: [], next: 'stuck' }
		]);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await scrollToEnd(store);
		expect(server.calls).toEqual([null, 'stuck']);
		expect(store.snapshot.ended).toBe(true);
		expect(store.snapshot.status).toBe('idle');
		await store.loadMore();
		expect(server.calls).toHaveLength(2);
	});

	it('stops on a repeated cursor even when the page repeats posts already shown', async () => {
		const server = scriptedServer([
			{ items: pageOf(100), next: 'a' },
			{ items: pageOf(100), next: 'a' }
		]);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await scrollToEnd(store);
		expect(server.calls).toHaveLength(2);
		expect(store.snapshot.ended).toBe(true);
		expect(store.snapshot.entries).toHaveLength(20);
	});

	it('stops after three empty pages in a row even when the cursor moves', async () => {
		let n = 0;
		const calls: (string | null)[] = [];
		const fetchPage = async (cursor: string | null): Promise<FeedPage> => {
			calls.push(cursor);
			n++;
			return {
				items: n === 1 ? pageOf(100).map((id) => post(id)) : [],
				next_cursor: `c${n}`,
				request_id: 'ab'.repeat(16),
				mode: 'chronological'
			};
		};
		const store = new FeedStore({ fetchPage });
		await scrollToEnd(store);
		expect(calls).toEqual([null, 'c1', 'c2', 'c3']);
		expect(store.snapshot.ended).toBe(true);
		expect(store.snapshot.entries).toHaveLength(20);
	});

	it('goes on after an empty page when the next one brings posts', async () => {
		const server = scriptedServer([
			{ items: pageOf(100), next: 'a' },
			{ items: [], next: 'b' },
			{ items: [], next: 'c' },
			{ items: pageOf(200), next: 'd' },
			{ items: [], next: 'e' },
			{ items: [], next: 'f' },
			{ items: pageOf(300), next: null }
		]);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await scrollToEnd(store);
		expect(server.calls).toEqual([null, 'a', 'b', 'c', 'd', 'e', 'f']);
		expect(ids(store)).toEqual([...pageOf(100), ...pageOf(200), ...pageOf(300)]);
		expect(store.snapshot.ended).toBe(true);
	});
});

describe('feed store: refresh', () => {
	it('restores the pages above exactly after a refresh prepended posts', async () => {
		const server = keysetServer(300);
		const store = new FeedStore({ fetchPage: server.fetchPage, maxPosts: 60 });
		await store.loadMore();
		server.prepend('990001');
		server.prepend('990002');
		server.prepend('990003');
		expect(await store.refresh()).toBe(3);
		for (let i = 0; i < 8; i++) await store.loadMore();
		expect(store.snapshot.hasEarlier).toBe(true);
		const seen: string[][] = [ids(store)];
		for (let i = 0; i < 50 && store.snapshot.hasEarlier; i++) {
			await store.loadEarlier();
			seen.push(ids(store));
		}
		const top = ids(store);
		expect(top).toEqual(server.ids.slice(0, top.length));
		expect(new Set(top).size).toBe(top.length);
		// Every post from the newest to the furthest loaded was on screen once, in order.
		const union = [...new Set(seen.flat())].sort((a, b) => Number(b) - Number(a));
		expect(union).toEqual(server.ids.slice(0, union.length));
	});

	it('does nothing while the feed waits for a retry or shows an error', async () => {
		const clock = manualClock();
		const fetchPage = vi.fn(async () => {
			throw new ApiFailure('unavailable', 0, 'down');
		});
		const store = new FeedStore({ fetchPage, timer: clock.timer, now: clock.now });
		await store.loadMore();
		await store.loadMore();
		expect(store.snapshot.status).toBe('error');
		const before = fetchPage.mock.calls.length;
		expect(await store.refresh()).toBe(0);
		expect(fetchPage).toHaveBeenCalledTimes(before);

		const limited = vi.fn(async () => {
			throw new ApiFailure('rate_limited', 429, 'slow down', 30);
		});
		const waiting = new FeedStore({ fetchPage: limited, timer: clock.timer, now: clock.now });
		await waiting.loadMore();
		expect(waiting.snapshot.status).toBe('waiting');
		expect(await waiting.refresh()).toBe(0);
		expect(limited).toHaveBeenCalledTimes(1);
	});

	it('prepends only the posts newer than the first one shown', async () => {
		const server = feedServer(30);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		server.prepend('990001');
		server.prepend('990002');
		const added = await store.refresh();
		expect(added).toBe(2);
		expect(ids(store).slice(0, 3)).toEqual(['990002', '990001', server.ids[2]]);
		expect(new Set(ids(store)).size).toBe(ids(store).length);
	});

	it('offers a fresh page instead of leaving a gap when nothing overlaps', async () => {
		const server = feedServer(30);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		for (let i = 0; i < 25; i++) server.prepend(String(990100 + i));
		await store.refresh();
		expect(store.snapshot.hasFresh).toBe(true);
		expect(ids(store)[0]).toBe(server.ids[25]);
		store.showFresh();
		expect(ids(store)[0]).toBe('990124');
		expect(store.snapshot.hasFresh).toBe(false);
	});
});

// Home tapped again, Refresh or "New posts" pressed once must end with the newest post first.
// With 40 new posts the refresh kept them apart and the old post stayed on top: a second press
// was needed.
describe('feed store: the newest posts on request', () => {
	for (const n of [1, 3, 40, 120]) {
		it(`shows the newest post first after one request with ${n} new posts`, async () => {
			const server = keysetServer(300);
			const store = new FeedStore({ fetchPage: server.fetchPage });
			for (let i = 0; i < 3; i++) await store.loadMore();
			for (let i = 0; i < n; i++) server.prepend(String(990000 + i));
			const got = await store.latest();
			expect(ids(store)[0]).toBe(String(990000 + n - 1));
			expect(ids(store)).toEqual(server.ids.slice(0, ids(store).length));
			expect(store.snapshot.hasFresh).toBe(false);
			expect(got).toEqual(n < 20 ? { added: n, replaced: false } : { added: 0, replaced: true });
		});
	}

	it('shows the newest post first when the top of the feed was out of the window', async () => {
		const server = keysetServer(300);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		for (let i = 0; i < 8; i++) await store.loadMore();
		expect(store.snapshot.hasEarlier).toBe(true);
		server.prepend('990000');
		expect(await store.latest()).toEqual({ added: 0, replaced: true });
		expect(ids(store)).toEqual(server.ids.slice(0, 20));
		expect(store.snapshot.hasEarlier).toBe(false);
		// The window goes on from there with the same stop rules: one page more per request.
		await store.loadMore();
		expect(ids(store)).toEqual(server.ids.slice(0, 40));
	});

	it('changes nothing when nothing is new', async () => {
		const server = keysetServer(300);
		const store = new FeedStore({ fetchPage: server.fetchPage });
		await store.loadMore();
		const before = ids(store);
		expect(await store.latest()).toEqual({ added: 0, replaced: false });
		expect(ids(store)).toEqual(before);
	});
});

describe('feed store: failures', () => {
	const unavailable = () => new ApiFailure('unavailable', 0, 'down');

	it('retries a failed load with growing back off, then waits for the user', async () => {
		const clock = manualClock();
		const server = feedServer(30);
		let failures = 10;
		const fetchPage = vi.fn(async (c: string | null, s: AbortSignal) => {
			if (failures-- > 0) throw unavailable();
			return server.fetchPage(c, s);
		});
		const store = new FeedStore({
			fetchPage,
			timer: clock.timer,
			now: clock.now,
			random: () => 1,
			maxAutoRetries: 3
		});
		await store.loadMore();
		expect(store.snapshot.status).toBe('error');
		expect(store.snapshot.retryAt).toBe(1000);
		await clock.advance(999);
		expect(fetchPage).toHaveBeenCalledTimes(1);
		await clock.advance(1);
		expect(fetchPage).toHaveBeenCalledTimes(2);
		await clock.advance(2000);
		expect(fetchPage).toHaveBeenCalledTimes(3);
		await clock.advance(4000);
		expect(fetchPage).toHaveBeenCalledTimes(4);
		await clock.advance(60_000);
		expect(fetchPage).toHaveBeenCalledTimes(4);
		expect(store.snapshot.retryAt).toBeNull();
		failures = 0;
		await store.retry();
		expect(store.snapshot.status).toBe('idle');
		expect(store.snapshot.entries).toHaveLength(20);
	});

	it('waits for Retry-After after a 429 before asking again', async () => {
		const clock = manualClock();
		const server = feedServer(30);
		let limited = true;
		const fetchPage = vi.fn(async (c: string | null, s: AbortSignal) => {
			if (limited) {
				limited = false;
				throw new ApiFailure('rate_limited', 429, 'slow down', 7);
			}
			return server.fetchPage(c, s);
		});
		const store = new FeedStore({ fetchPage, timer: clock.timer, now: clock.now, random: () => 1 });
		await store.loadMore();
		expect(store.snapshot.status).toBe('waiting');
		expect(store.snapshot.failure?.code).toBe('rate_limited');
		await clock.advance(6999);
		expect(fetchPage).toHaveBeenCalledTimes(1);
		await clock.advance(1);
		expect(fetchPage).toHaveBeenCalledTimes(2);
		expect(store.snapshot.entries).toHaveLength(20);
	});

	it('counts 429 retries against the retry cap, then waits for the user', async () => {
		const clock = manualClock();
		const fetchPage = vi.fn(async () => {
			throw new ApiFailure('rate_limited', 429, 'slow down', 1);
		});
		const store = new FeedStore({
			fetchPage,
			timer: clock.timer,
			now: clock.now,
			maxAutoRetries: 3
		});
		await store.loadMore();
		await clock.advance(600_000);
		expect(fetchPage).toHaveBeenCalledTimes(4);
		expect(store.snapshot.retryAt).toBeNull();
		expect(store.snapshot.status).toBe('error');
	});

	it('does not retry a failure that a retry cannot fix', async () => {
		const clock = manualClock();
		const fetchPage = vi.fn(async () => {
			throw new ApiFailure('validation_failed', 422, 'bad mode');
		});
		const store = new FeedStore({ fetchPage, timer: clock.timer, now: clock.now });
		await store.loadMore();
		expect(store.snapshot.status).toBe('error');
		await clock.advance(120_000);
		expect(fetchPage).toHaveBeenCalledTimes(1);
	});
});

describe('feed store: abort on navigation', () => {
	it('aborts the request in flight, cancels a pending retry and ignores a late answer', async () => {
		const answer = deferred<FeedPage>();
		let signal: AbortSignal | undefined;
		const store = new FeedStore({
			fetchPage: (_c, s) => {
				signal = s;
				return answer.promise;
			}
		});
		const loading = store.loadMore();
		store.abort();
		expect(signal?.aborted).toBe(true);
		answer.resolve({
			items: [post('1')],
			next_cursor: null,
			request_id: 'ef'.repeat(16),
			mode: 'chronological'
		});
		await loading;
		expect(store.snapshot.entries).toEqual([]);
		expect(store.snapshot.status).toBe('idle');

		const clock = manualClock();
		const failing = vi.fn(async () => {
			throw new ApiFailure('unavailable', 0, 'down');
		});
		const other = new FeedStore({ fetchPage: failing, timer: clock.timer, now: clock.now });
		await other.loadMore();
		other.abort();
		await clock.advance(60_000);
		expect(failing).toHaveBeenCalledTimes(1);
	});
});

describe('feed store: scroll position', () => {
	it('keeps the anchor until the page takes it back once', () => {
		const store = new FeedStore({ fetchPage: feedServer(1).fetchPage });
		store.saveScroll({ id: '42', offset: -120 });
		expect(store.takeScroll()).toEqual({ id: '42', offset: -120 });
		expect(store.takeScroll()).toBeNull();
	});
});

describe('feed store: no stored responses', () => {
	it('writes nothing to localStorage or sessionStorage', async () => {
		const setItem = vi.fn();
		const storage = {
			setItem,
			getItem: () => null,
			removeItem: vi.fn(),
			clear: vi.fn(),
			key: () => null,
			length: 0
		};
		vi.stubGlobal('localStorage', storage);
		vi.stubGlobal('sessionStorage', storage);
		const store = new FeedStore({ fetchPage: feedServer(60).fetchPage });
		await store.loadMore();
		await store.loadMore();
		await store.refresh();
		store.saveScroll({ id: '1', offset: 0 });
		await flush();
		expect(setItem).not.toHaveBeenCalled();
		expect(store.snapshot.entries).toHaveLength(40);
	});
});

describe('live region announcements', () => {
	it('announces loaded posts at most once per gap and sums what came between', () => {
		let t = 0;
		const announce = createAnnouncer(() => t, 10_000);
		expect(announce.loaded(20)).toBe('20 more posts loaded.');
		t = 3000;
		expect(announce.loaded(20)).toBeNull();
		t = 6000;
		expect(announce.loaded(1)).toBeNull();
		t = 10_000;
		expect(announce.loaded(20)).toBe('41 more posts loaded.');
		t = 11_000;
		expect(announce.loaded(1)).toBeNull();
		expect(announce.flush()).toBe('1 more post loaded.');
		expect(announce.flush()).toBeNull();
	});
});
