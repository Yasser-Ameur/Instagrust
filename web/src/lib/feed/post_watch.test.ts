// The post page while the post it shows is processing (DESIGN 6.5): it asks for the post again on
// the schedule of the profile's tile watch and swaps in what the server answers.
import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { medium, post } from './test-support.ts';
import { POLL_FIRST_MS, POLL_MAX_MS } from './unpublished.ts';
import { watchPost } from './post_watch.ts';

const processing: PostView = {
	...post('7'),
	state: 'processing',
	published_at: null,
	media: [medium('processing')]
};
const published: PostView = { ...processing, state: 'published', media: [medium('ready')] };
const failed: PostView = { ...processing, state: 'failed', media: [medium('failed', 'too_large')] };

function harness(answers: (PostView | ApiFailure | 'hang')[]) {
	let shown: PostView | null = processing;
	let gone = false;
	const timers: { fn: () => void; ms: number; live: boolean }[] = [];
	const asked: AbortSignal[] = [];
	const watch = watchPost({
		current: () => shown,
		get: (id, signal) => {
			expect(id).toBe('7');
			asked.push(signal);
			const next = answers.shift() ?? 'hang';
			if (next === 'hang') return new Promise<PostView>(() => {});
			return next instanceof ApiFailure ? Promise.reject(next) : Promise.resolve(next);
		},
		show: (p) => (shown = p),
		gone: () => {
			gone = true;
			shown = null;
		},
		signedOut: async () => false,
		visible: () => true,
		online: () => true,
		later: (fn, ms) => {
			const t = { fn, ms, live: true };
			timers.push(t);
			return () => (t.live = false);
		},
		on: () => () => {}
	});
	const fire = async () => {
		const t = timers.filter((x) => x.live && x.ms <= POLL_MAX_MS).at(-1);
		if (!t) return false;
		t.live = false;
		t.fn();
		for (let i = 0; i < 5; i++) await Promise.resolve();
		return true;
	};
	const waits = () => timers.filter((t) => t.ms <= POLL_MAX_MS).map((t) => t.ms);
	return { watch, fire, waits, asked, shown: () => shown, gone: () => gone };
}

describe('the post page watching a processing post', () => {
	it('asks again 2 s later, doubling while nothing changes, and swaps in the published post', async () => {
		const h = harness([processing, processing, published]);
		h.watch.kick();
		expect(h.waits()).toEqual([POLL_FIRST_MS]);
		await h.fire();
		await h.fire();
		expect(h.waits()).toEqual([2_000, 4_000, 8_000]);
		await h.fire();
		expect(h.shown()).toBe(published);
		// Nothing is processing any more: the watch asks no more.
		expect(await h.fire()).toBe(false);
		expect(h.asked).toHaveLength(3);
	});

	it('shows the failed post, so the page can say why', async () => {
		const h = harness([failed]);
		h.watch.kick();
		await h.fire();
		expect(h.shown()).toBe(failed);
		expect(await h.fire()).toBe(false);
	});

	it('gives the page up as gone on a 404', async () => {
		const h = harness([new ApiFailure('not_found', 404, 'gone')]);
		h.watch.kick();
		await h.fire();
		expect(h.gone()).toBe(true);
		expect(await h.fire()).toBe(false);
	});

	it('waits at least the Retry-After of a 429', async () => {
		const h = harness([new ApiFailure('rate_limited', 429, 'slow', 20)]);
		h.watch.kick();
		await h.fire();
		expect(h.waits().at(-1)).toBe(20_000);
		expect(h.shown()).toBe(processing);
	});

	it('aborts the ask in flight and asks no more once the page is left', async () => {
		const h = harness(['hang']);
		h.watch.kick();
		await h.fire();
		expect(h.asked[0].aborted).toBe(false);
		h.watch.stop();
		expect(h.asked[0].aborted).toBe(true);
		expect(await h.fire()).toBe(false);
	});

	it('does not start for a post that is not processing', () => {
		const h = harness([]);
		h.watch.kick();
		expect(h.waits()).toEqual([POLL_FIRST_MS]);
		const idle = watchPost({
			current: () => published,
			get: () => Promise.reject(new Error('not asked')),
			show: () => {},
			gone: () => {},
			signedOut: async () => false,
			visible: () => true,
			online: () => true,
			later: () => {
				throw new Error('no wait is set');
			},
			on: () => () => {}
		});
		idle.kick();
	});
});
