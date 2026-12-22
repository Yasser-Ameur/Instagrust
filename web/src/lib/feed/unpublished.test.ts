import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { MediaView, PostView } from '#lib/api/types.ts';
import { endStart } from '#lib/start_data.ts';
import { gridFor } from './profile_grid.ts';
import { post } from './test-support.ts';
import { OwnTiles } from './own_tiles.svelte.ts';
import {
	ASK_WAIT_MS,
	browserWatch,
	ChangedThenFailed,
	ME_TIMEOUT_MS,
	POLL_FIRST_MS,
	POLL_MAX_MS,
	checkOwnTiles,
	deleteUnpublished,
	describePost,
	failureWords,
	mark,
	noPostsYet,
	pollUnpublished
} from './unpublished.ts';

// The author's own posts still processing or failed (DESIGN 6.5, PRD section 6): the profile shows
// them as tiles with a Processing or Failed badge, a failed one with its cause in words and Delete.

function medium(state: MediaView['state'], failure: MediaView['failure'] = null): MediaView {
	return {
		id: '5',
		kind: 'image',
		state,
		failure,
		width: null,
		height: null,
		duration_ms: null,
		thumbhash: null,
		renditions: [],
		poster: null,
		hls: null
	};
}

function failed(...media: MediaView[]): PostView {
	return { ...post('11'), state: 'failed', published_at: null, media };
}

function json(body: unknown, status = 200): Response {
	return new Response(body === null ? null : JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

function server(answer: (url: string, method: string) => Response): string[] {
	const calls: string[] = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push(`${init.method} ${url}`);
		return answer(url, init.method ?? 'GET');
	});
	return calls;
}

afterEach(() => {
	endStart();
	vi.unstubAllGlobals();
});

describe('a failed post in words', () => {
	it('says the code of its first failed medium', () => {
		expect(failureWords(failed(medium('ready'), medium('failed', 'corrupt')))).toBe(
			'The file is damaged.'
		);
		expect(failureWords(failed(medium('failed', 'too_small')))).toBe('The photo is too small.');
	});

	it('says the server failed when no medium carries a code', () => {
		expect(failureWords(failed(medium('processing')))).toBe('Processing failed on the server.');
		expect(failureWords(failed())).toBe('Processing failed on the server.');
	});
});

describe('a tile described', () => {
	it('by its caption, cut at 120 characters, or by its kind', () => {
		expect(describePost({ ...post('1'), caption: '  ' })).toBe('Photo post');
		expect(describePost({ ...post('1'), kind: 'video', caption: '' })).toBe('Video post');
		expect(describePost({ ...post('1'), caption: 'x'.repeat(130) })).toBe(`${'x'.repeat(120)}…`);
		expect(describePost({ ...post('1'), caption: 'Lake' })).toBe('Lake');
	});
});

describe('deleting a failed post', () => {
	it('sends DELETE /posts/{id}', async () => {
		const calls = server(() => json(null, 204));
		await deleteUnpublished('11');
		expect(calls).toEqual(['DELETE /api/v1/posts/11']);
	});

	it('counts a post already gone as deleted', async () => {
		server(() => json({ error: { code: 'not_found', message: 'x' } }, 404));
		await expect(deleteUnpublished('11')).resolves.toBeUndefined();
	});

	it('passes any other failure on', async () => {
		server(() => json({ error: { code: 'rate_limited', message: 'x' } }, 429));
		await expect(deleteUnpublished('11')).rejects.toMatchObject({ code: 'rate_limited' });
	});
});

describe('the grid of the own profile', () => {
	it('reports the unpublished posts of each first page, and nothing for later pages', async () => {
		const waiting = { ...post('30'), state: 'processing' as const };
		server((url) =>
			json(
				url.includes('cursor=')
					? { items: [post('2')], next_cursor: null }
					: { items: [post('3')], next_cursor: 'c1', unpublished: [waiting] }
			)
		);
		const seen: PostView[][] = [];
		const grid = gridFor('42');
		grid.onUnpublished = (u) => seen.push(u);
		await grid.loadMore();
		await grid.loadMore();
		expect(seen).toEqual([[waiting]]);
		expect(grid.snapshot.entries.map((e) => e.post.id)).toEqual(['3', '2']);
	});

	it('reports an empty list when the first page has none, as for every other viewer', async () => {
		server(() => json({ items: [post('3')], next_cursor: null }));
		const seen: PostView[][] = [];
		const grid = gridFor('42');
		grid.onUnpublished = (u) => seen.push(u);
		await grid.loadMore();
		expect(seen).toEqual([[]]);
	});

	it('tells the page now listening: a kept grid speaks to the page that came back, else to none', async () => {
		server(() => json({ items: [post('3')], next_cursor: null, unpublished: [failed()] }));
		const gone: string[] = [];
		const live: number[] = [];
		const grid = gridFor('42');
		grid.onUnpublished = () => gone.push('heard');
		await grid.loadMore();
		// The page left: nothing listens while the grid is kept.
		grid.onUnpublished = null;
		await grid.refresh();
		// The page came back and listens with its own state, with the mark the request was sent at.
		grid.onUnpublished = (_u, sent) => live.push(sent);
		await grid.refresh();
		expect(gone).toEqual(['heard']);
		expect(live).toHaveLength(1);
		expect(live[0]).toBeGreaterThan(0);
	});
	it('reads its first page for the tiles alone, even while the grid loads more', async () => {
		let release: () => void = () => {};
		server((url) =>
			url.includes('cursor=')
				? (new Promise<Response>(
						(r) => (release = () => r(json({ items: [], next_cursor: null })))
					) as never)
				: json({ items: [post('3')], next_cursor: 'c1', unpublished: [failed()] })
		);
		const grid = gridFor('42');
		await grid.loadMore();
		const more = grid.loadMore();
		const seen: string[][] = [];
		grid.onUnpublished = (u) => seen.push(u.map((p) => p.id));
		await grid.readTiles();
		expect(seen).toEqual([[failed().id]]);
		release();
		await more;
	});

	it('forgets the failure of a first page once a first page answers', async () => {
		let fail = true;
		server(() =>
			fail
				? json({ error: { code: 'rate_limited', message: 'x' } }, 429)
				: json({ items: [post('3')], next_cursor: null, unpublished: [failed()] })
		);
		const grid = gridFor('42');
		await grid.loadMore();
		fail = false;
		await grid.retry();
		expect(grid.snapshot.entries).toHaveLength(1);
		expect(grid.takeFailure()).toBeNull();
	});

	it('keeps the failure of a first page for the watch of processing posts', async () => {
		server(() => json({ error: { code: 'unauthenticated', message: 'x' } }, 401));
		const grid = gridFor('42');
		await grid.loadMore();
		expect(grid.takeFailure()).toMatchObject({ status: 401 });
		expect(grid.takeFailure()).toBeNull();
	});
});

describe('every failure code the server sends', () => {
	// sn_media::worker::FailCode in snake case, the list the server can store on a medium.
	const CODES = [
		'unsupported_format',
		'bad_container',
		'too_many_pixels',
		'too_large',
		'corrupt',
		'too_long',
		'not_vertical',
		'no_video_stream',
		'timeout',
		'killed',
		'internal',
		'too_small',
		'frame_rate_too_high'
	] as const;

	it('has words of its own for a photo and for a video', () => {
		for (const code of CODES)
			for (const kind of ['image', 'video'] as const) {
				const words = failureWords(failed({ ...medium('failed', code), kind }));
				expect(words, `${kind} ${code}`).toMatch(/^[A-Z].*\.$/);
				if (code !== 'internal')
					expect(words, `${kind} ${code}`).not.toBe('Processing failed on the server.');
			}
	});
});

describe('the empty grid sentence', () => {
	it('is never said while an unpublished tile shows', () => {
		expect(noPostsYet(true, true, 0, 1)).toBe(false);
		expect(noPostsYet(true, true, 0, 0)).toBe(true);
		expect(noPostsYet(false, true, 0, 0)).toBe(false);
		expect(noPostsYet(true, true, 3, 0)).toBe(false);
	});
});

describe('watching processing posts', () => {
	function harness(o: { pending?: boolean; visible?: boolean; online?: boolean } = {}) {
		const s = { pending: o.pending ?? true, visible: o.visible ?? true, online: o.online ?? true };
		const timers: { fn: () => void; ms: number; live: boolean }[] = [];
		const handlers: Record<string, (() => void)[]> = { visible: [], online: [] };
		const checks: number[] = [];
		let changed = false;
		let failure: unknown = null;
		let ended = 0;
		let signedOut = true;
		let hangMe = false;
		const poll = pollUnpublished({
			pending: () => s.pending,
			check: async () => {
				checks.push(timers.length);
				if (failure) throw failure;
				return changed;
			},
			signedOut: async () => {
				ended++;
				if (hangMe) return new Promise<boolean>(() => {});
				return signedOut;
			},
			visible: () => s.visible,
			online: () => s.online,
			later: (fn, ms) => {
				const t = { fn, ms, live: true };
				timers.push(t);
				return () => (t.live = false);
			},
			on: (type, fn) => {
				handlers[type].push(fn);
				return () => handlers[type].splice(handlers[type].indexOf(fn), 1);
			}
		});
		const fire = async () => {
			const t = timers.filter((x) => x.live).at(-1);
			if (!t) return false;
			t.live = false;
			t.fn();
			await new Promise((r) => setTimeout(r, 0));
			return true;
		};
		const waits = () => timers.map((t) => t.ms);
		return {
			s,
			poll,
			fire,
			waits,
			checks,
			handlers,
			setChanged: (v: boolean) => (changed = v),
			fail: (f: unknown) => (failure = f),
			ended: () => ended,
			stillSignedIn: () => (signedOut = false),
			hangMe: () => (hangMe = true)
		};
	}

	it('asks again after 2 s, doubling to at most 30 s while nothing changes', async () => {
		const h = harness();
		h.poll.kick();
		for (let i = 0; i < 7; i++) await h.fire();
		expect(h.waits()).toEqual([2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000, 30_000]);
		expect(h.checks).toHaveLength(7);
		expect(POLL_FIRST_MS).toBe(2_000);
		expect(POLL_MAX_MS).toBe(30_000);
	});

	it('starts again at 2 s after a change', async () => {
		const h = harness();
		h.poll.kick();
		await h.fire();
		await h.fire();
		h.setChanged(true);
		await h.fire();
		expect(h.waits()).toEqual([2_000, 4_000, 8_000, 2_000]);
	});

	it('stops once no post is processing, and a kick does nothing then', async () => {
		const h = harness();
		h.poll.kick();
		h.s.pending = false;
		await h.fire();
		expect(h.checks).toHaveLength(0);
		expect(h.waits()).toEqual([2_000]);
		h.poll.kick();
		expect(h.waits()).toEqual([2_000]);
	});

	it('sends nothing while hidden or offline, and asks at once when the page is back', async () => {
		const h = harness({ visible: false });
		h.poll.kick();
		await h.fire();
		expect(h.checks).toHaveLength(0);
		h.s.visible = true;
		h.s.online = false;
		for (const fn of h.handlers.visible) fn();
		await new Promise((r) => setTimeout(r, 0));
		expect(h.checks).toHaveLength(0);
		h.s.online = true;
		for (const fn of h.handlers.online) fn();
		await new Promise((r) => setTimeout(r, 0));
		expect(h.checks).toHaveLength(1);
	});

	it('keeps its backoff when kicked while it waits, as every answer kicks it', async () => {
		const h = harness();
		h.poll.kick();
		await h.fire();
		h.poll.kick();
		await h.fire();
		expect(h.waits()).toEqual([2_000, 4_000, 8_000]);
	});

	it('goes on as after a failed check when GET /me says the session is still there', async () => {
		const h = harness();
		h.stillSignedIn();
		h.poll.kick();
		h.fail(new ApiFailure('unauthenticated', 401, 'x'));
		await h.fire();
		await h.fire();
		await h.fire();
		expect(h.ended()).toBe(3);
		// Each GET /me runs under its timeout, cleared once it answered.
		const t = ME_TIMEOUT_MS;
		expect(h.waits()).toEqual([2_000, t, 4_000, t, 8_000, t, 16_000]);
	});

	it('gives GET /me 10 s on a 401, then goes on as after a failed check', async () => {
		const h = harness();
		h.hangMe();
		h.poll.kick();
		h.fail(new ApiFailure('unauthenticated', 401, 'x'));
		await h.fire();
		expect(h.ended()).toBe(1);
		expect(h.waits()).toEqual([2_000, ME_TIMEOUT_MS]);
		expect(ME_TIMEOUT_MS).toBe(10_000);
		// Offline and back while GET /me hangs: the watch still runs once it timed out.
		h.s.online = false;
		h.s.online = true;
		for (const fn of h.handlers.online) fn();
		await h.fire();
		expect(h.waits()).toEqual([2_000, ME_TIMEOUT_MS, 4_000]);
		h.fail(null);
		h.setChanged(true);
		await h.fire();
		expect(h.checks).toHaveLength(2);
		expect(h.waits()).toEqual([2_000, ME_TIMEOUT_MS, 4_000, 2_000]);
	});

	it('restarts at once when the page comes back after GET /me timed out', async () => {
		const h = harness();
		h.hangMe();
		h.poll.kick();
		h.fail(new ApiFailure('unauthenticated', 401, 'x'));
		await h.fire();
		h.s.visible = false;
		await h.fire();
		// The wait after the timeout found the page hidden: nothing is sent and nothing waits.
		await h.fire();
		expect(h.checks).toHaveLength(1);
		h.s.visible = true;
		h.fail(null);
		for (const fn of h.handlers.visible) fn();
		await new Promise((r) => setTimeout(r, 0));
		expect(h.checks).toHaveLength(2);
	});

	it('stops on a 401 and hands over to the ended session, which sends the reader to sign in', async () => {
		const h = harness();
		h.poll.kick();
		h.fail(new ApiFailure('unauthenticated', 401, 'x'));
		await h.fire();
		expect(h.ended()).toBe(1);
		expect(await h.fire()).toBe(false);
		h.poll.kick();
		for (const fn of h.handlers.visible) fn();
		expect(h.waits()).toEqual([2_000, ME_TIMEOUT_MS]);
	});

	it('starts again at 2 s after a check that saw a change and then failed, after any Retry-After', async () => {
		const h = harness();
		h.poll.kick();
		await h.fire();
		h.fail(new ChangedThenFailed(new ApiFailure('internal', 500, 'x')));
		await h.fire();
		h.fail(new ChangedThenFailed(new ApiFailure('rate_limited', 429, 'x', 20)));
		await h.fire();
		expect(h.waits()).toEqual([2_000, 4_000, 2_000, 20_000]);
		expect(h.ended()).toBe(0);
	});

	it('waits at least the Retry-After of a 429', async () => {
		const h = harness();
		h.poll.kick();
		h.fail(new ApiFailure('rate_limited', 429, 'x', 20));
		await h.fire();
		h.fail(new ApiFailure('rate_limited', 429, 'x', 90));
		await h.fire();
		h.fail(new ApiFailure('rate_limited', 429, 'x'));
		await h.fire();
		expect(h.waits()).toEqual([2_000, 20_000, 90_000, 30_000]);
		expect(h.ended()).toBe(0);
	});

	it('keeps one timer at a time and stops for good', async () => {
		const h = harness();
		h.poll.kick();
		h.poll.kick();
		expect(h.waits()).toEqual([2_000]);
		h.poll.stop();
		expect(await h.fire()).toBe(false);
		expect(h.handlers.visible).toHaveLength(0);
	});
});

describe('a check of the own profile', () => {
	const tile = (id: string, state: PostView['state']): PostView => ({
		...post(id),
		state,
		published_at: null
	});
	// A grid whose next first page lists `list`: 9 left it and published beyond the first page.
	const setup = () => {
		const tiles = new OwnTiles([tile('9', 'processing'), tile('8', 'failed')]);
		const grid = {
			refresh: async () => {
				tiles.receive([tile('8', 'failed')], mark(), []);
				return 0;
			},
			takeFailure: () => null
		};
		return { tiles, grid };
	};
	const never = () => () => {};

	it('asks for the post of a waiting tile and fails as the ask fails, a 429 with its wait', async () => {
		const { tiles, grid } = setup();
		const busy = new ApiFailure('rate_limited', 429, 'x', 40);
		let counts = 0;
		await expect(
			checkOwnTiles(
				grid,
				tiles,
				async () => {
					throw busy;
				},
				() => counts++,
				never
			)
		).rejects.toBe(busy);
		expect(tiles.pending()).toBe(true);
		expect(counts).toBe(0);
	});

	it('holds the post once it answers and reads the counts once', async () => {
		const { tiles, grid } = setup();
		const asked: string[] = [];
		let counts = 0;
		const changed = await checkOwnTiles(
			grid,
			tiles,
			async (id) => (asked.push(id), post(id)),
			() => counts++,
			never
		);
		expect(asked).toEqual(['9']);
		expect(changed).toBe(true);
		expect(counts).toBe(1);
		expect(tiles.pending()).toBe(false);
		expect(tiles.held.map((p) => p.id)).toEqual(['9']);
	});

	it('reports a change it saw even when the ask then fails', async () => {
		const { tiles } = setup();
		const busy = new ApiFailure('rate_limited', 429, 'x', 40);
		let counts = 0;
		const grid = {
			refresh: async () => {
				tiles.receive([tile('8', 'failed')], mark(), []);
				return 1;
			},
			takeFailure: () => null
		};
		const check = checkOwnTiles(
			grid,
			tiles,
			async () => {
				throw busy;
			},
			() => counts++,
			never
		);
		await expect(check).rejects.toBeInstanceOf(ChangedThenFailed);
		await check.catch((e: ChangedThenFailed) => expect(e.failure).toBe(busy));
		expect(counts).toBe(1);
	});

	it('passes the failure of the first page on before asking for anything', async () => {
		const { tiles } = setup();
		const down = new ApiFailure('internal', 503, 'x');
		const asked: string[] = [];
		await expect(
			checkOwnTiles(
				{ refresh: async () => 0, takeFailure: () => down },
				tiles,
				async (id) => (asked.push(id), post(id)),
				() => {},
				never
			)
		).rejects.toBe(down);
		expect(asked).toEqual([]);
	});

	it('waits at most 10 s for a post that does not answer, and does not ask for it again meanwhile', async () => {
		const { tiles, grid } = setup();
		const asked: string[] = [];
		const timers: { fn: () => void; ms: number; live: boolean }[] = [];
		const later = (fn: () => void, ms: number) => {
			const t = { fn, ms, live: true };
			timers.push(t);
			return () => (t.live = false);
		};
		const get = (id: string) => (asked.push(id), new Promise<PostView>(() => {}));
		const first = checkOwnTiles(grid, tiles, get, () => {}, later);
		await new Promise((r) => setTimeout(r, 0));
		expect(timers.map((t) => t.ms)).toEqual([ASK_WAIT_MS]);
		expect(ASK_WAIT_MS).toBe(10_000);
		timers[0].fn();
		await expect(first).resolves.toBe(false);
		// The next check reads the first page again; the post still in flight is not asked again.
		const second = checkOwnTiles(grid, tiles, get, () => {}, later);
		await new Promise((r) => setTimeout(r, 0));
		timers[1].fn();
		await second;
		expect(asked).toEqual(['9']);
		expect(tiles.pending()).toBe(true);
	});

	it('clears its wait once the posts answered', async () => {
		const { tiles, grid } = setup();
		const timers: { live: boolean }[] = [];
		const later = () => {
			const t = { live: true };
			timers.push(t);
			return () => (t.live = false);
		};
		await checkOwnTiles(
			grid,
			tiles,
			async (id) => post(id),
			() => {},
			later
		);
		expect(timers.map((t) => t.live)).toEqual([false]);
	});
});

describe('the browser side of a watch', () => {
	afterEach(() => vi.unstubAllGlobals());

	it('reads whether the page shows and the browser has a connection from the browser', () => {
		const doc = { visibilityState: 'hidden' };
		const nav = { onLine: false };
		vi.stubGlobal('document', doc);
		vi.stubGlobal('navigator', nav);
		const watch = browserWatch(async () => false);
		expect(watch.visible()).toBe(false);
		expect(watch.online()).toBe(false);
		doc.visibilityState = 'visible';
		nav.onLine = true;
		expect(watch.visible()).toBe(true);
		expect(watch.online()).toBe(true);
	});
});
