import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { post } from '#lib/feed/test-support.ts';
import { engagementOf } from './engagement.svelte.ts';

// The counts an action row shows: a tap moves the like count at once, and a counts event that
// already includes the confirmed like does not count it twice.

let answer: (() => void) | null;

beforeEach(() => {
	answer = null;
	vi.stubGlobal(
		'fetch',
		() =>
			new Promise<Response>((resolve) => {
				answer = () => resolve(new Response(null, { status: 204 }));
			})
	);
});

afterEach(() => vi.unstubAllGlobals());

function withCounts(id: string, likes: number, liked = false) {
	const p = post(id);
	p.counts = { likes, comments: 2 };
	p.liked = liked;
	return p;
}

describe('engagement counts', () => {
	it('moves the like count with a tap and keeps it right through counts events', async () => {
		const e = engagementOf(withCounts('101', 10));
		e.toggle(undefined);
		expect(e.liked).toBe(true);
		expect(e.shownLikes).toBe(11);
		// An event from before the like committed: the tap is still added.
		e.setCounts(10, 2);
		expect(e.shownLikes).toBe(11);
		answer?.();
		await e.control.settled();
		// The event after the commit counts the like itself.
		e.setCounts(11, 2);
		expect(e.shownLikes).toBe(11);
		e.setCounts(15, 3);
		expect(e.shownLikes).toBe(15);
		expect(e.comments).toBe(3);
	});

	it('takes one away for an unlike of a post the viewer liked', () => {
		const e = engagementOf(withCounts('102', 5, true));
		e.toggle(undefined);
		expect(e.shownLikes).toBe(4);
	});

	it('keeps what was learnt for a post object shown before and takes a fresh one', async () => {
		const kept = withCounts('103', 1);
		const first = engagementOf(kept);
		first.toggle(undefined);
		answer?.();
		await first.control.settled();
		expect(engagementOf(kept)).toBe(first);
		expect(engagementOf(kept).liked).toBe(true);
		const fresh = engagementOf(withCounts('103', 7, false));
		expect(fresh).not.toBe(first);
		expect(fresh.shownLikes).toBe(7);
		expect(fresh.liked).toBe(false);
	});

	it('keeps the state while a like request runs, even for a fresh copy', () => {
		const first = engagementOf(withCounts('104', 1));
		first.toggle(undefined);
		expect(engagementOf(withCounts('104', 1))).toBe(first);
	});

	it('never shows fewer than 0 likes or comments', () => {
		const e = engagementOf(withCounts('105', 0, true));
		e.setCounts(0, 0);
		e.addComments(-1);
		expect(e.comments).toBe(0);
		e.toggle(undefined);
		expect(e.shownLikes).toBe(0);
	});
});
