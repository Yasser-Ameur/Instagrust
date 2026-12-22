import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { OwnTiles } from './own_tiles.svelte.ts';
import { deferred, post } from './test-support.ts';
import { mark } from './unpublished.ts';

// The author's processing and failed posts on their own profile (DESIGN 6.5).

const failed = (id: string): PostView => ({ ...post(id), state: 'failed', published_at: null });
const processing = (id: string): PostView => ({
	...post(id),
	state: 'processing',
	published_at: null
});
const none: PostView[] = [];
const cells = (t: OwnTiles) => t.lead().map((c) => `${c.post.id}${c.tile ? ' tile' : ''}`);

describe('the first cells of the grid', () => {
	it('are the unpublished posts, newest first, as tiles', () => {
		const t = new OwnTiles();
		t.receive([processing('9'), failed('8')], mark(), none);
		expect(cells(t)).toEqual(['9 tile', '8 tile']);
	});

	it('keep the cell of a tile that published, now holding its post, so nothing moves', () => {
		const t = new OwnTiles();
		t.receive([processing('9'), failed('8')], mark(), none);
		t.receive([failed('8')], mark(), [post('9'), post('3')]);
		expect(cells(t)).toEqual(['9', '8 tile']);
		expect(t.pending()).toBe(false);
		expect(t.held.map((p) => p.id)).toEqual(['9']);
	});

	it('keep the cell of a tile that published beyond the first page, holding the post fetched', async () => {
		const t = new OwnTiles();
		t.receive([processing('9'), failed('8')], mark(), none);
		// Published, but 24 newer posts came first: the first page does not hold it.
		t.receive([failed('8')], mark(), none);
		expect(cells(t)).toEqual(['9 tile', '8 tile']);
		const asked: string[] = [];
		await t.askWaiting(
			async (id) => (asked.push(id), post(id)),
			() => {}
		);
		expect(asked).toEqual(['9']);
		expect(cells(t)).toEqual(['9', '8 tile']);
		expect(t.held.map((p) => p.id)).toEqual(['9']);
		// It stays held while later first pages leave it out, and is not asked for again.
		t.receive([failed('8')], mark(), none);
		await t.askWaiting(
			async (id) => (asked.push(id), post(id)),
			() => {}
		);
		expect(asked).toEqual(['9']);
		expect(cells(t)).toEqual(['9', '8 tile']);
	});

	it('let the cell go when the post fetched is gone or not published', async () => {
		const t = new OwnTiles([processing('9'), processing('7'), failed('8')]);
		t.receive([failed('8')], mark(), none);
		const published: string[] = [];
		await t.askWaiting(
			async (id) => {
				if (id === '9') throw new ApiFailure('not_found', 404, 'gone');
				return failed(id);
			},
			() => published.push('x')
		);
		expect(cells(t)).toEqual(['8 tile']);
		expect(published).toEqual([]);
		expect(t.pending()).toBe(false);
	});

	it('put a new unpublished post first and drop one gone from both lists once fetched', async () => {
		const t = new OwnTiles();
		t.receive([processing('9'), failed('8')], mark(), none);
		t.receive([processing('10'), processing('9')], mark(), none);
		await t.askWaiting(
			async () => {
				throw new ApiFailure('not_found', 404, 'gone');
			},
			() => {}
		);
		expect(cells(t)).toEqual(['10 tile', '9 tile']);
	});

	it('start from the kept list on the way back', () => {
		expect(cells(new OwnTiles([failed('8')]))).toEqual(['8 tile']);
	});
});

describe('deleting', () => {
	it('sends one DELETE per post while it runs, and runs several posts at once', async () => {
		const t = new OwnTiles([failed('9'), failed('8')]);
		const sent: string[] = [];
		const answers = new Map<string, ReturnType<typeof deferred<void>>>();
		const del = (id: string) => {
			sent.push(id);
			const d = deferred<void>();
			answers.set(id, d);
			return d.promise;
		};
		const first = t.remove('9', del);
		const again = t.remove('9', del);
		const other = t.remove('8', del);
		expect(sent).toEqual(['9', '8']);
		expect([...t.deleting].sort()).toEqual(['8', '9']);
		await expect(again).resolves.toBe(false);
		answers.get('9')!.resolve();
		await expect(first).resolves.toBe(true);
		expect([...t.deleting]).toEqual(['8']);
		expect(t.posts.map((p) => p.id)).toEqual(['8']);
		answers.get('8')!.reject(new Error('x'));
		await expect(other).rejects.toThrow('x');
		expect(t.deleting.size).toBe(0);
		expect(t.posts.map((p) => p.id)).toEqual(['8']);
	});
});

describe('a deleted tile', () => {
	const gone = async (t: OwnTiles, id: string) => t.remove(id, async () => {});

	it('stays away from a list sent before its delete finished', async () => {
		const t = new OwnTiles([failed('9'), failed('8')]);
		const sentBefore = mark();
		await gone(t, '8');
		t.receive([failed('9'), failed('8')], sentBefore, none);
		expect(t.posts.map((p) => p.id)).toEqual(['9']);
	});

	it('is forgotten once a list sent after the delete omits it', async () => {
		const t = new OwnTiles([failed('8')]);
		await gone(t, '8');
		t.receive([failed('8')], mark() - 1, none);
		expect(t.posts).toEqual([]);
		t.receive([], mark(), none);
		// A list sent later that names it again is the server's word: it shows.
		t.receive([failed('8')], mark(), none);
		expect(t.posts.map((p) => p.id)).toEqual(['8']);
	});
});

describe('first page lists', () => {
	// The way back reads the first page (sent first, answered late) while the watch reads it again.
	it('are applied in send order: a published tile does not turn back into a tile', () => {
		const t = new OwnTiles([processing('9'), failed('8')]);
		const early = mark();
		t.receive([failed('8')], mark(), [post('9')]);
		t.receive([processing('9'), failed('8')], early, none);
		expect(cells(t)).toEqual(['9', '8 tile']);
		expect(t.pending()).toBe(false);
	});

	it('are applied in send order: a tile gone elsewhere does not come back', async () => {
		const t = new OwnTiles([processing('9'), failed('8')]);
		const early = mark();
		t.receive([processing('9')], mark(), none);
		await t.askWaiting(
			async () => {
				throw new ApiFailure('not_found', 404, 'gone');
			},
			() => {}
		);
		t.receive([processing('9'), failed('8')], early, none);
		expect(cells(t)).toEqual(['9 tile']);
	});
});

describe('a tile waiting for its post', () => {
	const left = () => {
		const t = new OwnTiles([processing('9'), failed('8')]);
		// 9 left the list and the first page does not hold it.
		t.receive([failed('8')], mark(), none);
		return t;
	};

	it('keeps the watch going while it waits', () => {
		expect(left().pending()).toBe(true);
		const t = new OwnTiles([failed('9'), failed('8')]);
		t.receive([failed('8')], mark(), none);
		expect(t.pending()).toBe(true);
	});

	it('is asked for once at a time, however many readers ask', async () => {
		const t = left();
		const answer = deferred<PostView>();
		const asked: string[] = [];
		const get = (id: string) => (asked.push(id), answer.promise);
		const a = t.askWaiting(get, () => {});
		const b = t.askWaiting(get, () => {});
		expect(asked).toEqual(['9']);
		answer.resolve(post('9'));
		await Promise.all([a, b]);
		expect(cells(t)).toEqual(['9', '8 tile']);
		expect(t.pending()).toBe(false);
	});

	it.each([
		['a 500', new ApiFailure('internal', 500, 'x')],
		['a 403', new ApiFailure('forbidden', 403, 'x')],
		['a lost request', new ApiFailure('unavailable', 0, 'x')]
	])('stays a tile after %s and is asked for again on the next ask', async (_, failure) => {
		const t = left();
		const published: string[] = [];
		await expect(
			t.askWaiting(
				async () => {
					throw failure;
				},
				() => published.push('x')
			)
		).rejects.toBe(failure);
		expect(cells(t)).toEqual(['9 tile', '8 tile']);
		expect(t.pending()).toBe(true);
		await t.askWaiting(
			async (id) => post(id),
			() => published.push('9')
		);
		expect(cells(t)).toEqual(['9', '8 tile']);
		expect(published).toEqual(['9']);
	});

	it('passes a 429 on first, so the watch waits its Retry-After', async () => {
		const t = new OwnTiles([processing('9'), processing('7'), failed('8')]);
		t.receive([failed('8')], mark(), none);
		const busy = new ApiFailure('rate_limited', 429, 'x', 40);
		await expect(
			t.askWaiting(
				async (id) => {
					throw id === '9' ? new ApiFailure('internal', 500, 'x') : busy;
				},
				() => {}
			)
		).rejects.toBe(busy);
	});
});

describe('a late answer to the ask for a waiting post', () => {
	afterEach(() => vi.useRealTimers());
	const left = () => {
		const t = new OwnTiles([processing('9'), failed('8')]);
		t.receive([failed('8')], mark(), none);
		return t;
	};

	it('a 429 however late keeps the next ask away until its Retry-After has passed', async () => {
		vi.useFakeTimers();
		const t = left();
		const answers: ReturnType<typeof deferred<PostView>>[] = [];
		const get = () => {
			const d = deferred<PostView>();
			answers.push(d);
			return d.promise;
		};
		const first = t.askWaiting(get, () => {});
		// The 429 lands 12 s later, after any check stopped waiting for it.
		await vi.advanceTimersByTimeAsync(12_000);
		answers[0].reject(new ApiFailure('rate_limited', 429, 'x', 40));
		await expect(first).rejects.toBeInstanceOf(ApiFailure);
		await vi.advanceTimersByTimeAsync(39_000);
		void t.askWaiting(get, () => {}).catch(() => {});
		expect(answers).toHaveLength(1);
		await vi.advanceTimersByTimeAsync(1_000);
		const again = t.askWaiting(get, () => {});
		expect(answers).toHaveLength(2);
		answers[1].resolve(post('9'));
		await again;
		expect(cells(t)).toEqual(['9', '8 tile']);
	});

	it('an ask unanswered after 60 s is aborted, and the next ask sends again', async () => {
		vi.useFakeTimers();
		const t = left();
		const signals: AbortSignal[] = [];
		const get = (_: string, signal: AbortSignal) =>
			new Promise<PostView>((_, reject) => {
				signals.push(signal);
				signal.addEventListener('abort', () => reject(new ApiFailure('unavailable', 0, 'x')));
			});
		const first = expect(t.askWaiting(get, () => {})).rejects.toBeInstanceOf(ApiFailure);
		await vi.advanceTimersByTimeAsync(59_999);
		void t.askWaiting(get, () => {}).catch(() => {});
		expect(signals).toHaveLength(1);
		expect(signals[0].aborted).toBe(false);
		await vi.advanceTimersByTimeAsync(1);
		expect(signals[0].aborted).toBe(true);
		await first;
		void t.askWaiting(get, () => {}).catch(() => {});
		expect(signals).toHaveLength(2);
		expect(t.pending()).toBe(true);
	});

	it('a late 200 still gives the post its cell', async () => {
		vi.useFakeTimers();
		const t = left();
		const answer = deferred<PostView>();
		const ask = t.askWaiting(
			() => answer.promise,
			() => {}
		);
		await vi.advanceTimersByTimeAsync(14_000);
		answer.resolve(post('9'));
		await ask;
		expect(cells(t)).toEqual(['9', '8 tile']);
	});
});
