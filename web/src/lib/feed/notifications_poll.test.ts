import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Notification, Page } from '#lib/api/types.ts';
import { NotificationsPoll, POLL_INTERVAL_MS } from './notifications.ts';
import { flush, manualClock, user } from './test-support.ts';

function note(id: string, read = false): Notification {
	return {
		id,
		kind: 'follow',
		actor: user('3', 'grace'),
		post_id: null,
		comment_id: null,
		statement_id: null,
		report_id: null,
		created_at: '2026-12-06T10:00:00Z',
		read
	};
}

class FakeDoc {
	visibilityState: DocumentVisibilityState = 'visible';
	private listeners = new Set<() => void>();
	addEventListener(_t: 'visibilitychange', fn: () => void) {
		this.listeners.add(fn);
	}
	removeEventListener(_t: 'visibilitychange', fn: () => void) {
		this.listeners.delete(fn);
	}
	set(state: DocumentVisibilityState) {
		this.visibilityState = state;
		for (const fn of this.listeners) fn();
	}
	get count() {
		return this.listeners.size;
	}
}

class FakeWin {
	private listeners = new Set<() => void>();
	addEventListener(_t: 'focus', fn: () => void) {
		this.listeners.add(fn);
	}
	removeEventListener(_t: 'focus', fn: () => void) {
		this.listeners.delete(fn);
	}
	focus() {
		for (const fn of this.listeners) fn();
	}
}

function setup(first: Notification[] = [note('30'), note('20', true)]) {
	const clock = manualClock();
	const doc = new FakeDoc();
	const win = new FakeWin();
	const signals: AbortSignal[] = [];
	let page: Page<Notification> = { items: first, next_cursor: 'older~1' };
	const fetchPage = vi.fn(async (_cursor: string | null, signal: AbortSignal) => {
		signals.push(signal);
		return page;
	});
	const markRead = vi.fn(async (_id: string) => {});
	const poll = new NotificationsPoll({
		fetchPage,
		markRead,
		doc,
		win,
		timer: clock.timer,
		now: clock.now
	});
	return {
		clock,
		doc,
		win,
		signals,
		fetchPage,
		markRead,
		poll,
		setPage: (p: Page<Notification>) => (page = p)
	};
}

describe('notifications poll: timing', () => {
	it('polls at start and every 60 s while the tab is visible: 4 requests in 3 minutes', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		expect(t.fetchPage).toHaveBeenCalledTimes(1);
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		await t.clock.advance(2 * POLL_INTERVAL_MS);
		expect(t.fetchPage).toHaveBeenCalledTimes(4);
		t.poll.stop();
	});

	it('stops while the tab is hidden and polls at once when it shows again', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		t.doc.set('hidden');
		await t.clock.advance(3 * POLL_INTERVAL_MS);
		expect(t.fetchPage).toHaveBeenCalledTimes(1);
		t.doc.set('visible');
		await flush();
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.fetchPage).toHaveBeenCalledTimes(3);
		t.poll.stop();
	});

	it('aborts the request in flight when the tab is hidden', async () => {
		const t = setup();
		t.fetchPage.mockImplementationOnce((_c, signal) => {
			t.signals.push(signal);
			return new Promise(() => {});
		});
		t.poll.start();
		t.doc.set('hidden');
		expect(t.signals[0].aborted).toBe(true);
		t.poll.stop();
	});

	it('does not start polling while started hidden', async () => {
		const t = setup();
		t.doc.visibilityState = 'hidden';
		t.poll.start();
		await t.clock.advance(3 * POLL_INTERVAL_MS);
		expect(t.fetchPage).not.toHaveBeenCalled();
		t.poll.stop();
	});

	it('polls on focus, but not twice within a few seconds', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		await t.clock.advance(10_000);
		t.win.focus();
		await flush();
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		await t.clock.advance(1_000);
		t.win.focus();
		await flush();
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		t.poll.stop();
	});

	it('removes its listeners and timers on stop', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		t.poll.stop();
		expect(t.doc.count).toBe(0);
		await t.clock.advance(5 * POLL_INTERVAL_MS);
		t.win.focus();
		expect(t.fetchPage).toHaveBeenCalledTimes(1);
	});

	it('waits for Retry-After when it is longer than the interval', async () => {
		const t = setup();
		t.fetchPage.mockRejectedValueOnce(new ApiFailure('rate_limited', 429, 'slow', 150));
		t.poll.start();
		await flush();
		expect(t.poll.snapshot.failure?.code).toBe('rate_limited');
		await t.clock.advance(POLL_INTERVAL_MS * 2);
		expect(t.fetchPage).toHaveBeenCalledTimes(1);
		await t.clock.advance(30_000);
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		t.poll.stop();
	});
});

describe('notifications poll: content', () => {
	it('merges pages by id, newest first, with no duplicates', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		t.setPage({ items: [note('40'), note('30', true)], next_cursor: 'older~1' });
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.poll.snapshot.items.map((n) => n.id)).toEqual(['40', '30', '20']);
		expect(t.poll.snapshot.items[1].read).toBe(true);
		t.poll.stop();
	});

	it('orders ids as numbers, not as text', async () => {
		const t = setup([note('100'), note('99')]);
		t.poll.start();
		await flush();
		t.setPage({ items: [note('1000')], next_cursor: null });
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.poll.snapshot.items.map((n) => n.id)).toEqual(['1000', '100', '99']);
		t.poll.stop();
	});

	it('marks read up to the newest notification shown, once per id', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		expect(t.markRead).toHaveBeenCalledWith('30');
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.markRead).toHaveBeenCalledTimes(1);
		t.setPage({ items: [note('50'), note('30', true)], next_cursor: null });
		await t.clock.advance(POLL_INTERVAL_MS);
		expect(t.markRead).toHaveBeenLastCalledWith('50');
		expect(t.markRead).toHaveBeenCalledTimes(2);
		t.poll.stop();
	});

	it('marks nothing read when everything is already read', async () => {
		const t = setup([note('30', true)]);
		t.poll.start();
		await flush();
		expect(t.markRead).not.toHaveBeenCalled();
		t.poll.stop();
	});

	it('loads older pages with the server cursor', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		expect(t.poll.snapshot.hasOlder).toBe(true);
		t.setPage({ items: [note('10', true)], next_cursor: null });
		await t.poll.loadOlder();
		expect(t.fetchPage).toHaveBeenLastCalledWith('older~1', expect.anything());
		expect(t.poll.snapshot.items.map((n) => n.id)).toEqual(['30', '20', '10']);
		expect(t.poll.snapshot.hasOlder).toBe(false);
		t.poll.stop();
	});

	it('offers no older page once the list holds the most it keeps, and says so', async () => {
		const many = Array.from({ length: 300 }, (_, i) => note(String(5000 - i), true));
		const t = setup(many);
		t.poll.start();
		await flush();
		expect(t.poll.snapshot.full).toBe(false);
		expect(t.poll.snapshot.hasOlder).toBe(true);
		t.setPage({
			items: Array.from({ length: 300 }, (_, i) => note(String(4000 - i), true)),
			next_cursor: 'older~2'
		});
		await t.poll.loadOlder();
		expect(t.poll.snapshot.items).toHaveLength(500);
		expect(t.poll.snapshot.full).toBe(true);
		expect(t.poll.snapshot.hasOlder).toBe(false);
		await t.poll.loadOlder();
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		t.poll.stop();
	});
});

describe('notifications poll: retry', () => {
	it('asks again at once when the user retries a failed first load', async () => {
		const t = setup();
		t.fetchPage.mockRejectedValueOnce(new ApiFailure('unavailable', 503, 'down'));
		t.poll.start();
		await flush();
		expect(t.poll.snapshot.failure?.code).toBe('unavailable');
		await t.poll.retry();
		expect(t.fetchPage).toHaveBeenCalledTimes(2);
		expect(t.poll.snapshot.failure).toBeNull();
		expect(t.poll.snapshot.loaded).toBe(true);
		t.poll.stop();
	});

	it('retries a failed older page with its own cursor', async () => {
		const t = setup();
		t.poll.start();
		await flush();
		t.fetchPage.mockRejectedValueOnce(new ApiFailure('unavailable', 503, 'down'));
		await t.poll.loadOlder();
		expect(t.poll.snapshot.failure?.code).toBe('unavailable');
		await t.poll.retry();
		expect(t.fetchPage).toHaveBeenLastCalledWith('older~1', expect.anything());
		expect(t.poll.snapshot.failure).toBeNull();
		t.poll.stop();
	});
});
